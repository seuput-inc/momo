/**
 * Declarative rebranding manifest for Stage 2: OMPdesk -> Momo (`seuput-inc/momo`).
 *
 * Covers Steps 1-12 of `docs/rebrand-momo-blueprint.md`, plus the finalized Stage 2
 * decision to retire `omp-compat` workflow/URLs/modules alongside legacy `seucode` and
 * Electron migration code so Momo starts clean on Tauri 2 at `v0.1.0`.
 *
 * External stock `omp` CLI adapter surfaces (`omp`, `@oh-my-pi/*`, `~/.omp/`,
 * `window.omp`, `resources/omp-builtin/`, 383 `OMP_GUI_*` env vars, `omp://*.md` docs),
 * third-party legal notices (`momobot` MIT), companion repo `seuput-inc/ompdesk-formal-tools`,
 * and personal handle `@SeuPut0705` are explicitly protected.
 */

export type RuleCategory =
	| "repo-slug"
	| "product-identity"
	| "installer-bundle"
	| "rust-workspace"
	| "data-paths"
	| "schemes-protocols"
	| "env-vars"
	| "agent-tools"
	| "builtin-skills"
	| "ui-themes"
	| "omp-compat"
	| "legacy-migration"
	| "crate-notices"
	| "structured-reset";

export interface BlueprintStep {
	readonly step: number;
	readonly id: string;
	readonly title: string;
	readonly automated: boolean;
	readonly summary: string;
}

export interface PathDeletion {
	/** Repository-relative path (POSIX slashes) to remove if present. */
	readonly path: string;
	readonly step: number;
	readonly category: "legacy-migration" | "omp-compat" | "crate-notices";
	readonly reason: string;
}

export interface PathRename {
	/** Repository-relative source path (POSIX slashes). */
	readonly from: string;
	/** Repository-relative destination path (POSIX slashes). */
	readonly to: string;
	readonly step: number;
	readonly category: "rust-workspace" | "data-paths" | "builtin-skills" | "agent-tools";
	readonly reason: string;
}

export interface ContentRule {
	readonly id: string;
	readonly step: number;
	readonly category: RuleCategory;
	readonly description: string;
	readonly pattern: RegExp;
	readonly replacement: string;
	/** If provided, apply only to files matching at least one prefix or regex (checked against post-move POSIX path). */
	readonly includePaths?: readonly (string | RegExp)[];
	/** If provided, skip files matching any prefix or regex (checked against post-move POSIX path). */
	readonly excludePaths?: readonly (string | RegExp)[];
}

export interface ProtectedLiteral {
	readonly id: string;
	readonly pattern: RegExp;
	readonly reason: string;
}

export interface StructuredFileReset {
	/** Repository-relative post-move POSIX path. */
	readonly path: string;
	readonly step: number;
	readonly description: string;
	readonly transform: (content: string) => string;
}

export interface PostDeletionTransform {
	/** Unique identifier for reporting and tracking. */
	readonly id: string;
	/** Repository-relative post-move POSIX path. */
	readonly path: string;
	readonly step: number;
	readonly category: "legacy-migration" | "omp-compat";
	readonly description: string;
	readonly transform: (content: string) => string;
}

export interface ManualFollowUp {
	readonly step: number;
	readonly id: string;
	readonly title: string;
	readonly details: string;
}

/** Ordered summary of Blueprint Steps 1-12 so reports and tests trace every rule back to the plan. */
export const BLUEPRINT_STEPS: readonly BlueprintStep[] = [
	{
		step: 1,
		id: "preflight-dead-weight",
		title: "Pre-Flight, Dead-Weight & omp-compat Retirement",
		automated: true,
		summary:
			"Delete legacy seucode/Electron migration files and retired omp-compat modules; reset package.json version to 0.1.0, release-keep.json, and .ai-memory.toml.",
	},
	{
		step: 2,
		id: "rust-workspace-rename",
		title: "Rust Workspace, Crate, Binary & Staged Directory Rename",
		automated: true,
		summary:
			"Move native/ompdesk -> native/momo and native/memory/ompdesk.json -> momo.json; rename Cargo crates, binaries, staged dirs, and Rust use paths (Cargo.lock refresh is manual).",
	},
	{
		step: 3,
		id: "identity-paths-schemes-env",
		title: "App Identity, Fresh Data Paths, Keychain, Sockets, Schemes & Env Vars",
		automated: true,
		summary:
			"Switch product IDs, repo slugs (seuput-inc/ompdesk & stale SeuPut0705/ompdesk -> seuput-inc/momo), OS data/cache/signing/.momo paths, keychain, sockets, URL schemes, and MOMO_* / OMP_GUI_MOMO_ROLES env vars.",
	},
	{
		step: 4,
		id: "agent-tools-xml-skills",
		title: "Agent Tools, XML Wrappers, Dotted Keys, MCP IDs & Builtin Skills",
		automated: true,
		summary:
			"Move bridge role files and authored skills inside kept resources/omp-builtin/; rename all 20 momo_* tools, <momo-*> XML tags (including native/memory hooks), momo.* journal keys, and MCP IDs.",
	},
	{
		step: 5,
		id: "golden-fixtures-formal",
		title: "Golden Fixtures, Formal Specs & Rust Inventory Sync",
		automated: true,
		summary:
			"Rewrite native/momo golden fixtures, formal/ annotations, and docs/rust-inventory/*.tsv paths while preserving seuput-inc/ompdesk-formal-tools.",
	},
	{
		step: 6,
		id: "brand-wordmark-icons",
		title: "Brand Wordmark, Icon Generation & Web Manifest",
		automated: false,
		summary:
			"Text references update automatically; WORDMARK_LETTERS geometry redesign in scripts/brand-svgs.ts and `bun run gen:icons` must run on macOS.",
	},
	{
		step: 7,
		id: "ui-copy-themes-docs",
		title: "UI Copy, Themes, Locales, Documentation & Legal Notices",
		automated: true,
		summary:
			"Rebrand EN/KO locales, native_labels.json, theme set ID/labels, root docs, NOTICE trademark clause, and reset CHANGELOG.md for v0.1.0 while preserving momobot MIT notices.",
	},
	{
		step: 8,
		id: "signing-workflows-licenses",
		title: "Signing Certificate, Workflows & License Regeneration",
		automated: false,
		summary:
			"Workflow paths/assets rebrand and old ompdesk-*-dependencies.txt delete automatically; cert rotation (Momo Code Signing), skills-bump.yml -> dev, v0.1.0 release.yml bootstrap gate, and notice regeneration are post-apply steps.",
	},
	{
		step: 9,
		id: "verification-gates",
		title: "Verification Gates (Rust, TypeScript, Biome, Vitest, Build)",
		automated: false,
		summary:
			"Run all 4 Rust workspaces + native/memory tests, check:types, biome, lint-surfaces, licenses:check, rust-runtime-scope, vitest, and production build.",
	},
	{
		step: 10,
		id: "zero-leak-audit",
		title: "Residual Reference Zero-Leak Audit",
		automated: true,
		summary: "Run scripts/rebrand-momo/verify.ts to confirm zero stray ompdesk/seucode/omp-compat/old-repo leaks.",
	},
	{
		step: 11,
		id: "readme-media-polish",
		title: "Re-Record README Media & Final Polish",
		automated: false,
		summary:
			"Run `bun run readme:media` on macOS and `bun run readme:check` to verify branded screenshots and links.",
	},
	{
		step: 12,
		id: "final-cutover",
		title: "Final Cutover, v0.1.0 Release & Machine Migration",
		automated: false,
		summary:
			"Push clean orphan initial commit to seuput-inc/momo (main & dev), publish v0.1.0, and complete fresh-data machine cutover while keeping ~/.omp/ intact.",
	},
];

/** Paths skipped completely by content rewrites (tooling itself, blueprint, historical corpus, third-party licenses). */
export const SKIP_CONTENT_PATHS: readonly string[] = [
	"scripts/rebrand-momo/",
	"docs/rebrand-momo-blueprint.md",
	"e2e/fixtures/work-verdict-corpus.json",
	"LICENSES/MIT-momobot.txt",
];

/**
 * External stock `omp` CLI adapter paths whose `omp` identifiers MUST stay `omp`
 * (stock binary, `@oh-my-pi/*`, `~/.omp/`, `window.omp`, `resources/omp-builtin/`,
 * 383 `OMP_GUI_*` env vars, `omp://*.md` docs).
 *
 * Note: brand copy like `OMPdesk` inside comments/errors of these files is still
 * rebranded to `Momo`, while all external `omp` adapter symbols remain untouched.
 */
export const EXTERNAL_OMP_ADAPTER_PATHS: readonly string[] = [
	"resources/gui-bridge/omp/",
	"resources/gui-bridge/omp-package.ts",
	"resources/gui-bridge/health.ts",
	"resources/gui-bridge/capabilities.ts",
	"resources/omp-builtin/",
	"native/momo/crates/core/src/agent/omp_adapter.rs",
	"native/momo/crates/core/src/agent/omp_contract.rs",
	"src/main/omp-runtime.ts",
	"src/main/omp-launch.ts",
	"src/shared/agent-backends.ts",
	"src/shared/omp-api.ts",
	"src/shared/omp-tested.json",
	"scripts/omp-boundary/",
	"scripts/omp-bump/",
	".omp/rules/",
	".omp/skills/",
];

/**
 * Literal spans masked before running content rules and restored verbatim afterwards.
 * Guarantees no replacement rule can ever damage external `omp` adapters, companion repo URLs,
 * author credits, or third-party MIT notices.
 */
export const PROTECTED_LITERALS: readonly ProtectedLiteral[] = [
	{
		id: "companion-formal-tools-repo",
		pattern: /seuput-inc\/ompdesk-formal-tools/g,
		reason: "External companion repo hosting pinned tla2tools.jar artifacts.",
	},
	{
		id: "companion-formal-tools-name",
		pattern: /\bompdesk-formal-tools\b/g,
		reason: "Short name of external companion formal-tools repository.",
	},
	{
		id: "stock-omp-doc-uri",
		pattern: /omp:\/\/[a-zA-Z0-9._/-]+\.md(?:#[a-zA-Z0-9._-]+)?/g,
		reason: "Upstream stock omp internal documentation URIs (e.g. omp://rpc.md, omp://sdk.md).",
	},
	{
		id: "momobot-mit-attribution",
		pattern: /\bmomobot\b/gi,
		reason: "Third-party MIT attribution (CopilotKit momobot) must stay verbatim.",
	},
	{
		id: "author-handle-url",
		pattern: /https:\/\/github\.com\/SeuPut0705(?![/A-Za-z0-9_.-])/g,
		reason: "Personal GitHub author profile URL (distinct from legacy SeuPut0705/ompdesk repo).",
	},
	{
		id: "author-handle-at",
		pattern: /@SeuPut0705\b/g,
		reason: "Personal author handle in README/credits.",
	},
	{
		id: "omp-builtin-outer-dir",
		pattern: /resources\/omp-builtin/g,
		reason: "Stock omp extension-root packaging folder name stays resources/omp-builtin/.",
	},
	{
		id: "kept-omp-gui-env-vars",
		pattern: /\bOMP_GUI_(?!OMPDESK_ROLES\b)[A-Z0-9_]+\b/g,
		reason: "383 internal OMP_GUI_* env vars stay unchanged; only OMP_GUI_OMPDESK_ROLES renames.",
	},
	{
		id: "stock-omp-package-scope",
		pattern: /@oh-my-pi\/[a-z0-9._/-]+/g,
		reason: "Upstream stock omp npm package specifiers stay verbatim.",
	},
];

/** Files and directories removed cleanly in Stage 2 (no legacy migration, retiring omp-compat, old crate notices). */
export const PATH_DELETIONS: readonly PathDeletion[] = [
	// Step 1: Zero legacy seucode & Electron-to-Tauri migration scaffolding
	{
		path: "native/ompdesk/crates/tauri-shell/src/legacy_user_data.rs",
		step: 1,
		category: "legacy-migration",
		reason: "Remove seucode -> ompdesk profile migration; Momo starts with fresh OS-standard data paths.",
	},
	{
		path: "src/main/legacy-user-data.test.ts",
		step: 1,
		category: "legacy-migration",
		reason: "Test exclusively covering retired seucode -> ompdesk profile migration.",
	},
	{
		path: "native/ompdesk/crates/shell/last-electron.json",
		step: 1,
		category: "legacy-migration",
		reason: "Retire v0.131.0 Electron baseline pin; Momo ships directly on Tauri 2 at v0.1.0.",
	},
	{
		path: "scripts/shell-move/webkit-store-mac.sh",
		step: 1,
		category: "legacy-migration",
		reason: "Retire OMPdesk v0.132.0 pre-CFBundleIdentifier WebKit store adoption test.",
	},
	{
		path: "scripts/shell-move/assisted-installer.yml",
		step: 1,
		category: "legacy-migration",
		reason: "Retire pre-Tauri assisted all-users Electron installer fixture.",
	},
	{
		path: "scripts/shell-move/keychain-ci.sh",
		step: 1,
		category: "legacy-migration",
		reason: "Retire OMPdesk v0.127.0 Electron keychain migration harness.",
	},
	{
		path: "src/main/update-release.fixtures/v0.131.0",
		step: 1,
		category: "legacy-migration",
		reason: "Retire v0.131.0 Electron update-release fixture directory.",
	},
	{
		path: "src/main/update-compatibility.test.ts",
		step: 1,
		category: "legacy-migration",
		reason: "Test exclusively covering retired v0.131.0 Electron updater compatibility fixture.",
	},
	{
		path: ".github/workflows/shell-batch-checks.yml",
		step: 1,
		category: "legacy-migration",
		reason: "Retire branch-only Electron/CEF move workflow targeting historical OMPdesk tags.",
	},

	// Step 1 / Step 8: Retire omp-compat workflow, branch scripts, and readers
	{
		path: ".github/workflows/omp-latest.yml",
		step: 1,
		category: "omp-compat",
		reason: "Retire hourly omp-compat branch verification workflow in Stage 2.",
	},
	{
		path: "docs/design/follow-omp.md",
		step: 1,
		category: "omp-compat",
		reason: "Retire design document exclusively describing the retired omp-compat branch.",
	},
	{
		path: "scripts/omp-bump/workflow.test.ts",
		step: 1,
		category: "omp-compat",
		reason: "Test exclusively covering retired omp-latest.yml and compat-run.ts.",
	},
	{
		path: "scripts/omp-bump/compat.ts",
		step: 1,
		category: "omp-compat",
		reason: "Retire omp-compat.json branch writer script.",
	},
	{
		path: "scripts/omp-bump/compat.test.ts",
		step: 1,
		category: "omp-compat",
		reason: "Test for retired omp-compat.json branch writer.",
	},
	{
		path: "scripts/omp-bump/compat-run.ts",
		step: 1,
		category: "omp-compat",
		reason: "Retire omp-compat workflow target planner.",
	},
	{
		path: "scripts/omp-bump/compat-run.test.ts",
		step: 1,
		category: "omp-compat",
		reason: "Test for retired omp-compat workflow target planner.",
	},
	{
		path: "src/shared/omp-compat.ts",
		step: 1,
		category: "omp-compat",
		reason: "Retire TypeScript omp-compat.json parser.",
	},
	{
		path: "src/shared/omp-compat.test.ts",
		step: 1,
		category: "omp-compat",
		reason: "Test for retired TypeScript omp-compat.json parser.",
	},
	{
		path: "src/shared/omp-compat-vectors.json",
		step: 1,
		category: "omp-compat",
		reason: "Shared test vectors for retired omp-compat parser.",
	},
	{
		path: "native/ompdesk/crates/core/src/setup/compat.rs",
		step: 1,
		category: "omp-compat",
		reason: "Retire local userData omp-compat.json cache reader.",
	},
	{
		path: "native/ompdesk/crates/core/src/tools/omp/compat.rs",
		step: 1,
		category: "omp-compat",
		reason: "Retire raw.githubusercontent.com omp-compat.json fetcher.",
	},

	// Step 8: Old OMPdesk crate notices (regenerated as LICENSES/momo-*-dependencies.txt)
	{
		path: "LICENSES/ompdesk-native-dependencies.txt",
		step: 8,
		category: "crate-notices",
		reason: "Replaced by LICENSES/momo-native-dependencies.txt via scripts/gen-crate-notices.ts.",
	},
	{
		path: "LICENSES/ompdesk-preview-dependencies.txt",
		step: 8,
		category: "crate-notices",
		reason: "Replaced by LICENSES/momo-preview-dependencies.txt via scripts/gen-crate-notices.ts.",
	},
	{
		path: "LICENSES/ompdesk-shell-dependencies.txt",
		step: 8,
		category: "crate-notices",
		reason: "Replaced by LICENSES/momo-shell-dependencies.txt via scripts/gen-crate-notices.ts.",
	},
	{
		path: "LICENSES/ompdesk-tauri-dependencies.txt",
		step: 8,
		category: "crate-notices",
		reason: "Replaced by LICENSES/momo-tauri-dependencies.txt via scripts/gen-crate-notices.ts.",
	},
];

/** Deterministic directory and file renames executed after PATH_DELETIONS and before content rewrites. */
export const PATH_RENAMES: readonly PathRename[] = [
	// Step 2: Rust workspace & ai-memory manifest
	{
		from: "native/ompdesk",
		to: "native/momo",
		step: 2,
		category: "rust-workspace",
		reason: "Rename primary Rust workspace root preserving relative #[path] and include_str! depth.",
	},
	{
		from: "native/memory/ompdesk.json",
		to: "native/memory/momo.json",
		step: 2,
		category: "rust-workspace",
		reason: "Rename ai-memory build manifest for Momo.",
	},

	// Step 3: Repo-local project hooks directory
	{
		from: ".ompdesk",
		to: ".momo",
		step: 3,
		category: "data-paths",
		reason: "Rename repo-local worktree/checks hooks folder from .ompdesk/ to .momo/.",
	},

	// Step 4: Bridge role files, tests, and authored builtin skills inside kept resources/omp-builtin/
	{
		from: "resources/gui-bridge/ompdesk-role-contracts.ts",
		to: "resources/gui-bridge/momo-role-contracts.ts",
		step: 4,
		category: "agent-tools",
		reason: "Rename model role contracts module.",
	},
	{
		from: "resources/gui-bridge/ompdesk-roles.ts",
		to: "resources/gui-bridge/momo-roles.ts",
		step: 4,
		category: "agent-tools",
		reason: "Rename model roles bridge module.",
	},
	{
		from: "src/main/bridge-ompdesk-roles-stock.test.ts",
		to: "src/main/bridge-momo-roles-stock.test.ts",
		step: 4,
		category: "agent-tools",
		reason: "Rename model roles stock integration test.",
	},
	{
		from: "src/main/ompdesk-check.test.ts",
		to: "src/main/momo-check.test.ts",
		step: 4,
		category: "agent-tools",
		reason: "Rename repo checks integration test.",
	},
	{
		from: "resources/omp-builtin/skills/ompdesk",
		to: "resources/omp-builtin/skills/momo",
		step: 4,
		category: "builtin-skills",
		reason: "Rename authored Momo control skill directory inside kept resources/omp-builtin/.",
	},
	{
		from: "resources/omp-builtin/skills/ompdesk-mobile-emulator",
		to: "resources/omp-builtin/skills/momo-mobile-emulator",
		step: 4,
		category: "builtin-skills",
		reason: "Rename authored Momo mobile emulator skill directory inside kept resources/omp-builtin/.",
	},
	{
		from: "resources/omp-builtin/formal/skills/ompdesk-formal-verify",
		to: "resources/omp-builtin/formal/skills/momo-formal-verify",
		step: 4,
		category: "builtin-skills",
		reason: "Rename authored Momo formal verification skill directory inside kept resources/omp-builtin/.",
	},
];

/** Files where the OS deep-link `omp://` protocol (distinct from stock `omp://*.md` doc URIs) is registered/parsed. */
export const OS_DEEPLINK_FILES: readonly (string | RegExp)[] = [
	".github/workflows/mac-checks.yml",
	".github/workflows/release.yml",
	"docs/rust-inventory/shell.tsv",
	"docs/rust-node-removal.md",
	"electron-builder.yml",
	"electron-builder.win.yml",
	"scripts/mac-bundle-info.cjs",
	"scripts/after-pack.cjs",
	"scripts/tauri-native-smoke.ts",
	"scripts/shell-move/",
	"native/momo/crates/shell/PROTOCOL.md",
	"native/momo/crates/shell/src/",
	"native/momo/crates/tauri-shell/src/",
	"src/main/packaging-config.test.ts",
	"src/main/shell-host/INVENTORY.md",
	"src/main/web/ipc-policy.ts",
	"src/renderer/App.tsx",
	"src/renderer/lib/open-external.ts",
	"src/renderer/lib/a2ui/catalog.test.ts",
	"src/renderer/locales/",
	"src/renderer/web/deep-link.ts",
	"src/renderer/web/shim.test.ts",
	"src/renderer/web/web-misc.test.ts",
	"src/shared/ipc-types.ts",
	".omp/rules/",
];

/** Files owning PWA Service Worker cache prefix names (`omp-shell-*`, `omp-assets-*`). */
export const SW_CACHE_FILES: readonly (string | RegExp)[] = [
	"src/renderer/web/sw-core.ts",
	"src/renderer/web/sw-core.test.ts",
	"src/renderer/web/sw-update.test.ts",
	".omp/rules/multi-viewer-web.md",
];

/** Deterministic structured file resets executed before generic content rules. */
export const STRUCTURED_FILE_RESETS: readonly StructuredFileReset[] = [
	{
		path: "package.json",
		step: 1,
		description: "Reset version to 0.1.0, package name to momo, and repository to github:seuput-inc/momo.",
		transform: content => {
			let updated = content;
			updated = updated.replace(/"name":\s*"ompdesk"/, '"name": "momo"');
			updated = updated.replace(/"version":\s*"[^"]+"/, '"version": "0.1.0"');
			updated = updated.replace(
				/"repository":\s*"github:seuput-inc\/ompdesk"/,
				'"repository": "github:seuput-inc/momo"',
			);
			return updated;
		},
	},
	{
		path: ".github/release-keep.json",
		step: 1,
		description: "Clear historical OMPdesk release pins for clean Momo v0.1.0 start.",
		transform: () => '{\n\t"latest": 3,\n\t"keep": {}\n}\n',
	},
	{
		path: ".ai-memory.toml",
		step: 1,
		description: "Point ai-memory project identity to github.com/seuput-inc/momo and project = momo.",
		transform: () =>
			["# Momo repository (github.com/seuput-inc/momo).", 'workspace = "default"', 'project = "momo"', ""].join(
				"\n",
			),
	},
	{
		path: "CHANGELOG.md",
		step: 7,
		description: "Reset CHANGELOG.md cleanly for Momo v0.1.0 initial release.",
		transform: () =>
			[
				"# Changelog",
				"",
				"## v0.1.0",
				"",
				"### English",
				"",
				"- Initial public release of **Momo**, a native desktop app for the stock `omp` coding agent.",
				"",
				"### 한국어",
				"",
				"- 스톡 `omp` 코딩 에이전트를 위한 데스크톱 앱 **Momo**의 첫 공개 릴리스입니다.",
				"",
			].join("\n"),
	},
];

/**
 * Deterministic post-deletion code and config transforms executed after PATH_DELETIONS/PATH_RENAMES
 * and before generic CONTENT_RULES so retiring legacy migration & omp-compat modules leaves zero
 * dangling `mod`/`use`/`import` references or broken build/CI files.
 */
export const POST_DELETION_TRANSFORMS: readonly PostDeletionTransform[] = [
	// --- 1. Rust core: remove deleted setup/compat.rs wiring ---
	{
		id: "retire-core-setup-compat",
		path: "native/momo/crates/core/src/setup/mod.rs",
		step: 1,
		category: "omp-compat",
		description: "Remove retired `mod compat;` declaration and `compat::register(registry);` call.",
		transform: content =>
			content
				.replace(/^[ \t]*pub\(crate\) mod compat;\r?\n/gm, "")
				.replace(/^[ \t]*compat::register\(registry\);\r?\n/gm, ""),
	},

	// --- 2. Rust core: remove deleted tools/omp/compat.rs wiring and strictly pin unattended updates to tested_omp ---
	{
		id: "retire-core-tools-omp-compat",
		path: "native/momo/crates/core/src/tools/omp/mod.rs",
		step: 1,
		category: "omp-compat",
		description:
			"Remove retired `mod compat;` and `fetch_compat` plumbing and pin unattended auto-updates strictly to exact `tested_omp`.",
		transform: content => {
			let updated = content;
			// Remove `mod compat;` and allow dead_code on `mod hold;` (hold::held_since stays intact for tests).
			updated = updated.replace(/^[ \t]*mod compat;\r?\n/gm, "");
			if (!/#\[allow\(dead_code\)\]\r?\n[ \t]*mod hold;/.test(updated)) {
				updated = updated.replace(/^([ \t]*)mod hold;/m, "$1#[allow(dead_code)]\n$1mod hold;");
			}
			// Replace `use compat::{...};` with inline exact-version and tested-pin helpers.
			updated = updated.replace(/^[ \t]*use compat::\{[^}]+\};\r?\n/gm, () =>
				[
					"/// `isExactVersion`: `^(0|[1-9]\\d{0,5})\\.(0|[1-9]\\d{0,5})\\.(0|[1-9]\\d{0,5})$`.",
					"fn is_exact(version: &str) -> bool {",
					"    let parts: Vec<&str> = version.split('.').collect();",
					"    parts.len() == 3",
					"        && parts.iter().all(|part| {",
					"            (1..=6).contains(&part.len())",
					"                && part.bytes().all(|byte| byte.is_ascii_digit())",
					"                && (*part == \"0\" || !part.starts_with('0'))",
					"        })",
					"}",
					"",
					"/// `isNewer(latest, installed)`: an order when both are versions, else any difference.",
					"fn is_newer(latest: &str, installed: &str) -> bool {",
					"    match crate::tailscale::compare_versions(latest, installed) {",
					"        Some(order) => order.is_gt(),",
					"        None => crate::fs::order::js_trim(latest) != crate::fs::order::js_trim(installed),",
					"    }",
					"}",
					"",
					"/// Strict exact tested-version pin for unattended passes (never steps down, never passes the registry).",
					"fn pinned_target(installed: &str, latest: &str, tested: &str) -> Option<String> {",
					"    (is_exact(tested) && is_newer(tested, installed) && !is_newer(tested, latest))",
					"        .then(|| tested.to_owned())",
					"}",
					"",
				].join("\n"),
			);
			// Remove `fetch_compat` from trait Deps and impl Deps for Real.
			updated = updated.replace(
				/[ \t]*\/\/\/ One read of the verified list's address\.\r?\n[ \t]*fn fetch_compat\(&self, tools: &Rc<Tools>\) -> LocalFuture<Fetched>;\r?\n/,
				"",
			);
			updated = updated.replace(
				/[ \t]*fn fetch_compat\(&self, tools: &Rc<Tools>\) -> LocalFuture<Fetched> \{\r?\n[\s\S]*?\r?\n[ \t]*\}\r?\n\r?\n/,
				"",
			);
			// Remove `compat: compat::Source` field and initializer from Part.
			updated = updated.replace(/^[ \t]*compat: compat::Source,\r?\n/gm, "");
			updated = updated.replace(/^[ \t]*compat: compat::Source::default\(\),\r?\n/gm, "");
			// Remove now-unused `first_seen` and `within_tested` helpers (keep `follow` because `takeover.rs` calls it).
			updated = updated.replace(
				/\/\/\/ When this computer first saw `version` held for verification \(`firstSeen`, the pref `ompHeldSeen`\)\.\r?\nfn first_seen\(tools: &Tools, version: &str\) -> String \{\r?\n[\s\S]*?\r?\n\}\r?\n\r?\n/,
				"",
			);
			updated = updated.replace(
				/\/\/\/ `#withinTested`: `version`'s major is known and at most the tested omp's\.\r?\nfn within_tested\(tools: &Tools, version: &str\) -> bool \{\r?\n[\s\S]*?\r?\n\}\r?\n\r?\n/,
				"",
			);
			// Simplify check() to strict exact-tested-version pinning without `compat::read` or same-major drift.
			updated = updated.replace(
				/[ \t]*let entry: Option<Entry> = if follow\(tools\) \{\r?\n[\s\S]*?[ \t]*\} else \{\r?\n[ \t]*None\r?\n[ \t]*\};\r?\n[ \t]*let checked_at = tools\.clock\.now_ms\(\);\r?\n[ \t]*let verified = entry\.as_ref\(\)\.map\(\|entry\| entry\.verified\.clone\(\)\);/,
				["    let checked_at = tools.clock.now_ms();", "    let verified: Option<Vec<String>> = None;"].join("\n"),
			);
			updated = updated.replace(
				/[ \t]*let followed = entry\r?\n[\s\S]*?let held = match &entry \{\r?\n[\s\S]*?reason: "untested-major",\r?\n[ \t]*since: None,\r?\n[ \t]*\}\),\r?\n[ \t]*\};/,
				[
					"    let pinned = pinned_target(&installed, &latest, &tested);",
					'    // Unattended passes strictly pin to the exact tested version; any newer untested release waits for "Update now".',
					"    let held = (is_newer(&latest, &installed) && pinned.as_deref() != Some(&latest)).then(|| Hold {",
					"        version: latest.clone(),",
					'        reason: "untested-major",',
					"        since: None,",
					"    });",
				].join("\n"),
			);
			updated = updated.replace(
				/[ \t]*let mut checked = json!\(\{\r?\n[ \t]*"path": path\(tools, trigger\),\r?\n[ \t]*"installed": installed,\r?\n[ \t]*"latest": latest,\r?\n[ \t]*"tested": tested,\r?\n[ \t]*\}\);\r?\n[ \t]*if let Some\(entry\) = &entry \{\r?\n[ \t]*checked\["verified"\] = json!\(entry\.verified\.last\(\)\);\r?\n[ \t]*\}/,
				[
					"    let checked = json!({",
					'        "path": path(tools, trigger),',
					'        "installed": installed,',
					'        "latest": latest,',
					'        "tested": tested,',
					"    });",
				].join("\n"),
			);
			updated = updated.replace(
				/[ \t]*if entry\.is_none\(\) \{\r?\n[ \t]*line\["tested"\] = json!\(tested\);\r?\n[ \t]*\}/,
				'        line["tested"] = json!(tested);',
			);
			updated = updated.replace(
				/[ \t]*let mut target = if entry\.is_some\(\) && !asked\(\) \{[\s\S]*?\.unwrap_or_else\(\|\| installed\.clone\(\)\);\r?\n[ \t]*\}\r?\n[ \t]*\}/,
				[
					"    let target = if asked() {",
					"        latest.clone()",
					"    } else {",
					"        pinned.unwrap_or_else(|| installed.clone())",
					"    };",
				].join("\n"),
			);
			// Clean doc comments referencing deleted `compat.rs`.
			updated = updated.replace(/ \(`compat\.rs`\)/g, "");
			updated = updated.replace(/ and `compat\.rs`/g, "");
			return updated;
		},
	},

	// --- 3. Rust core tests: prune retired compat.rs & omp-compat-vectors.json tests and cover exact tested pin ---
	{
		id: "retire-core-tools-omp-tests-compat",
		path: "native/momo/crates/core/src/tools/omp/tests.rs",
		step: 1,
		category: "omp-compat",
		description:
			"Remove retired `super::compat` mocks, `verified` compat tests, and `omp-compat-vectors.json` sections; pin tests to exact `TESTED` policy.",
		transform: content => {
			let updated = content;
			// Clean header comment naming retired omp-compat tests.
			updated = updated.replace(
				/\/\/! `omp-compat-source\.test\.ts`, `omp-hold-notice\.test\.ts`; `src\/shared\/omp-compat\.test\.ts`'s rules through the shared\r?\n\/\/! vectors\)\./,
				"//! `omp-hold-notice.test.ts`).",
			);
			// Remove `use super::compat::{self, Fetched};`.
			updated = updated.replace(/^[ \t]*use super::compat::\{[^}]+\};\r?\n/gm, "");
			// Align the default harness TESTED pin with the baseline Section 1 test fixture ("18.9.0").
			updated = updated.replace(/^const TESTED: &str = "18\.22\.2";$/m, 'const TESTED: &str = "18.9.0";');
			// Allow dead_code on test structs whose compat fields stay inert.
			if (!/#\[allow\(dead_code\)\]\r?\nstruct Set \{/.test(updated)) {
				updated = updated.replace(/^struct Set \{/m, "#[allow(dead_code)]\nstruct Set {");
			}
			if (!/#\[allow\(dead_code\)\]\r?\nstruct World \{/.test(updated)) {
				updated = updated.replace(/^struct World \{/m, "#[allow(dead_code)]\nstruct World {");
			}
			// Remove unused `strings` helper (only referenced by retired verified-list tests).
			updated = updated.replace(/fn strings\(list: &\[&str\]\) -> Vec<String> \{\r?\n[\s\S]*?\r?\n\}\r?\n\r?\n/, "");
			// Remove compat_gate / compat_replies / compat_reads from World definition and harness init.
			updated = updated.replace(/^[ \t]*compat_gate: RefCell<Option<oneshot::Receiver<\(\)>>>,\r?\n/gm, "");
			updated = updated.replace(
				/^[ \t]*\/\/\/ Replies of the list's address, in order; the last one repeats\. None: the list built from `set`\.\r?\n/gm,
				"",
			);
			updated = updated.replace(/^[ \t]*compat_replies: RefCell<Option<VecDeque<Fetched>>>,\r?\n/gm, "");
			updated = updated.replace(/^[ \t]*compat_reads: Cell<u32>,\r?\n/gm, "");
			updated = updated.replace(/^[ \t]*compat_gate: RefCell::default\(\),\r?\n/gm, "");
			updated = updated.replace(/^[ \t]*compat_replies: RefCell::default\(\),\r?\n/gm, "");
			updated = updated.replace(/^[ \t]*compat_reads: Cell::new\(0\),\r?\n/gm, "");
			// Remove `fn fetch_compat(...)` from impl Deps for Fake.
			updated = updated.replace(
				/[ \t]*fn fetch_compat\(&self, _: &Rc<Tools>\) -> LocalFuture<Fetched> \{\r?\n[\s\S]*?\r?\n[ \t]*\}\r?\n\r?\n/,
				"",
			);
			// Update Section 1 canary hold reason from retired "verifying" to "untested-major".
			updated = updated.replace(
				/Some\(held\("18\.9\.0-canary\.3", "verifying"\)\)/,
				'Some(held("18.9.0-canary.3", "untested-major"))',
			);
			// Replace retired verified-list + major-guard sections with strict exact-tested-pin tests.
			const verifiedStart = "\n// ---- OmpUpdater and the verified list";
			const holdNoticeStart = "\n// ---- The hold notice";
			const vIdx = updated.indexOf(verifiedStart);
			const hIdx = updated.indexOf(holdNoticeStart);
			if (vIdx >= 0 && hIdx > vIdx) {
				const exactPinTests = [
					"",
					"// ---- OmpUpdater exact tested-version pin -----------------------------------------------------------------------",
					"",
					"#[test]",
					"fn an_untested_minor_in_the_same_major_is_held_and_not_installed_unasked() {",
					"    run(|| async {",
					"        let h = harness(Opt {",
					"            installed: Some(TESTED),",
					"            ..Opt::default()",
					"        });",
					"        h.set(|s| {",
					'            s.latest = "18.10.0".into();',
					'            s.outcome = OmpUpdateOutcome::Updated("18.10.0".into());',
					"        });",
					"        h.start();",
					"        h.advance(0).await;",
					'        assert_eq!(h.calls(), ["fetch"]);',
					"        let state = h.state();",
					'        assert_eq!(held_of(&state), Some(held("18.10.0", "untested-major")));',
					'        assert!(state.get("verified").is_none(), "{state}");',
					"        h.advance(CHECK_INTERVAL_MS).await;",
					'        assert_eq!(h.count("update"), 0);',
					'        // Explicit "Update now" still installs the held release.',
					"        h.clear();",
					"        h.update_now().await.unwrap();",
					"        assert_eq!(",
					"            h.calls(),",
					'            ["fetch", "update 18.10.0", "release", "resume true", "toast 18.10.0"]',
					"        );",
					'        assert_eq!(h.state()["held"], Value::Null);',
					"    });",
					"}",
					"",
					"#[test]",
					"fn an_untested_major_is_held_while_bringing_older_installs_up_to_exact_tested() {",
					"    run(|| async {",
					"        let h = harness(Opt {",
					'            installed: Some("18.8.0"),',
					"            ..Opt::default()",
					"        });",
					"        h.set(|s| {",
					'            s.latest = "19.0.0".into();',
					"            s.outcome = OmpUpdateOutcome::Updated(TESTED.into());",
					"        });",
					"        h.start();",
					"        h.advance(0).await;",
					"        assert_eq!(",
					"            h.calls(),",
					"            [",
					'                "fetch",',
					'                "update 18.9.0 exact",',
					'                "release",',
					'                "resume true",',
					'                "toast 18.9.0"',
					"            ]",
					"        );",
					"        let state = h.state();",
					'        assert_eq!(state["installed"], TESTED);',
					'        assert_eq!(held_of(&state), Some(held("19.0.0", "untested-major")));',
					"        let steps: Vec<String> = h.logs().into_iter().map(|(step, _)| step).collect();",
					'        assert_eq!(steps, ["checked", "held", "started", "finished"]);',
					"    });",
					"}",
					"",
					"#[test]",
					"fn never_steps_down_nor_installs_unreadable_release_unasked() {",
					"    run(|| async {",
					"        let h = harness(Opt {",
					'            installed: Some("19.0.0"),',
					"            ..Opt::default()",
					"        });",
					'        h.set(|s| s.latest = "19.0.0".into());',
					"        h.start();",
					"        h.advance(0).await;",
					'        assert_eq!(h.count("update"), 0);',
					'        assert_eq!(h.state()["held"], Value::Null);',
					'        h.set(|s| s.latest = "19.0.1".into());',
					"        h.advance(CHECK_INTERVAL_MS).await;",
					'        assert_eq!(h.count("update"), 0);',
					'        assert_eq!(held_of(&h.state()), Some(held("19.0.1", "untested-major")));',
					'        h.set(|s| s.latest = "nightly-3f2a".into());',
					"        h.advance(CHECK_INTERVAL_MS).await;",
					'        assert_eq!(h.count("update"), 0);',
					"        assert_eq!(",
					"            held_of(&h.state()),",
					'            Some(held("nightly-3f2a", "untested-major"))',
					"        );",
					"    });",
					"}",
					"",
					"#[test]",
					"fn the_repair_pass_respects_pref_schedule_and_exact_tested_pin() {",
					"    run(|| async {",
					"        for (opt, reason) in [",
					"            (",
					"                Opt {",
					"                    enabled: false,",
					'                    installed: Some("18.8.0"),',
					"                    ..Opt::default()",
					"                },",
					'                "auto-update-off",',
					"            ),",
					"            (",
					"                Opt {",
					"                    scheduled: false,",
					'                    installed: Some("18.8.0"),',
					"                    ..Opt::default()",
					"                },",
					'                "not-scheduled",',
					"            ),",
					"        ] {",
					"            let h = harness(opt);",
					"            assert_eq!(h.repair().await, Ok(Value::Null));",
					"            assert!(h.calls().is_empty());",
					"            assert_eq!(",
					"                h.logs(),",
					'                [("skipped".into(), json!({"path": "repair", "reason": reason}))]',
					"            );",
					"        }",
					"        let h = harness(Opt {",
					'            installed: Some("18.8.0"),',
					"            ..Opt::default()",
					"        });",
					"        h.repair().await.unwrap();",
					"        assert_eq!(",
					"            h.calls(),",
					'            ["fetch", "update 18.9.0 exact", "release", "resume true", "toast 18.9.0"]',
					"        );",
					'        let repair = json!("repair");',
					"        assert_eq!(",
					"            h.steps(),",
					'            [("checked".into(), repair.clone()), ("started".into(), repair.clone()), ("finished".into(), repair)]',
					"        );",
					"        let h = harness(Opt {",
					"            installed: Some(TESTED),",
					"            ..Opt::default()",
					"        });",
					'        h.set(|s| s.latest = "18.10.0".into());',
					"        h.repair().await.unwrap();",
					'        assert_eq!(h.count("update"), 0);',
					'        assert_eq!(held_of(&h.state()), Some(held("18.10.0", "untested-major")));',
					"    });",
					"}",
					"",
					"#[test]",
					"fn the_repair_call_leaves_a_missing_or_broken_omp_to_setup() {",
					"    run(|| async {",
					"        let h = harness(Opt::default());",
					"        h.tools.setup.borrow_mut().items[2].presence =",
					"            Some(super::super::setup::Presence::Broken {",
					'                detail: "compiled".into(),',
					"                path: None,",
					"            });",
					'        assert_eq!(h.repair().await, Ok(Value::Null), "setup\'s retry, queued");',
					"        assert!(h.calls().is_empty());",
					"        assert!(",
					"            h.logs()",
					"                .iter()",
					'                .all(|(_, details)| details["path"] == "setup")',
					"        );",
					"    });",
					"}",
					"",
					"#[test]",
					"fn a_click_before_or_after_version_selection_follows_the_pass_boundary() {",
					"    run(|| async {",
					"        let h = harness(Opt {",
					"            installed: Some(TESTED),",
					"            ..Opt::default()",
					"        });",
					"        h.set(|s| {",
					'            s.latest = "19.0.0".into();',
					'            s.outcome = OmpUpdateOutcome::Updated("19.0.0".into());',
					"        });",
					"        let (open, gate) = oneshot::channel();",
					"        *h.w.fetch_gate.borrow_mut() = Some(gate);",
					"        h.start();",
					"        h.settle().await;",
					"        let clicked = h.update_now();",
					"        open.send(()).unwrap();",
					"        clicked.await.unwrap();",
					"        assert_eq!(",
					"            h.calls(),",
					'            ["fetch", "update 19.0.0", "release", "resume true", "toast 19.0.0"]',
					"        );",
					'        let manual = json!("manual");',
					"        assert_eq!(",
					"            h.steps(),",
					'            [("checked".into(), manual.clone()), ("started".into(), manual.clone()), ("finished".into(), manual)]',
					"        );",
					"        let h = harness(Opt {",
					'            installed: Some("18.8.0"),',
					"            ..Opt::default()",
					"        });",
					"        h.set(|s| {",
					'            s.latest = "19.0.0".into();',
					"            s.outcome = OmpUpdateOutcome::Updated(TESTED.into());",
					"        });",
					"        let (open, gate) = oneshot::channel();",
					"        *h.w.update_gate.borrow_mut() = Some(gate);",
					"        h.start();",
					"        h.advance(0).await;",
					"        let clicked = h.update_now();",
					"        open.send(()).unwrap();",
					"        clicked.await.unwrap();",
					"        assert_eq!(",
					"            h.calls(),",
					'            ["fetch", "update 18.9.0 exact", "release", "resume true", "toast 18.9.0"]',
					"        );",
					'        assert_eq!(held_of(&h.state()), Some(held("19.0.0", "untested-major")));',
					"    });",
					"}",
					"",
					"#[test]",
					"fn writes_a_line_for_a_failed_check_and_a_failed_install() {",
					"    run(|| async {",
					"        let h = harness(Opt {",
					'            installed: Some("18.8.0"),',
					"            ..Opt::default()",
					"        });",
					"        h.set(|s| {",
					"            s.fetch_errors",
					'                .push_back("getaddrinfo ENOTFOUND registry.npmjs.org".into())',
					"        });",
					"        h.start();",
					"        h.advance(0).await;",
					"        assert_eq!(",
					"            h.logs(),",
					"            [(",
					'                "failed".into(),',
					'                json!({"path": "launch", "reason": "check", "detail": "getaddrinfo ENOTFOUND registry.npmjs.org"})',
					"            )]",
					"        );",
					"        h.clear();",
					"        h.set(|s| {",
					'            s.latest = "18.10.0".into();',
					"            s.outcome =",
					'                OmpUpdateOutcome::Failed(json!({"reason": "install", "detail": "exit 1 — EBUSY"}));',
					"        });",
					"        h.update_now().await.unwrap();",
					"        assert_eq!(",
					"            h.logs(),",
					"            [",
					"                (",
					'                    "checked".into(),',
					'                    json!({"path": "manual", "installed": "18.8.0", "latest": "18.10.0", "tested": TESTED})',
					"                ),",
					"                (",
					'                    "started".into(),',
					'                    json!({"path": "manual", "from": "18.8.0", "target": "18.10.0"})',
					"                ),",
					"                (",
					'                    "failed".into(),',
					'                    json!({"path": "manual", "target": "18.10.0", "reason": "install", "detail": "exit 1 — EBUSY"})',
					"                ),",
					"            ]",
					"        );",
					"        assert_eq!(",
					"            h.w.items",
					"                .borrow()",
					"                .iter()",
					"                .rev()",
					'                .find(|item| item["k"] == "log")',
					'                .unwrap()["details"]["level"],',
					'            "warn"',
					"        );",
					"    });",
					"}",
					"",
					"#[test]",
					"fn a_hold_is_written_as_main_sends_it_whichever_the_reason() {",
					"    let hold = |reason, since: Option<&str>| Hold {",
					'        version: "19.0.0".into(),',
					"        reason,",
					"        since: since.map(str::to_owned),",
					"    };",
					"    assert_eq!(",
					'        json!(hold("verifying", None)),',
					'        json!({"version": "19.0.0", "reason": "verifying"})',
					"    );",
					"    assert_eq!(",
					'        json!(hold("failed", Some(SINCE))),',
					'        json!({"version": "19.0.0", "reason": "failed", "since": SINCE})',
					"    );",
					"    assert_eq!(",
					'        json!(hold("untested-major", None)),',
					'        json!({"version": "19.0.0", "reason": "untested-major"})',
					"    );",
					"}",
					"",
				].join("\n");
				updated = `${updated.slice(0, vIdx)}${exactPinTests}${updated.slice(hIdx)}`;
			}
			// Remove the retired compat-driven failed-hold integration test in the hold-notice section.
			updated = updated.replace(
				/#\[test\]\r?\nfn a_failed_hold_a_pass_finds_is_told_once_through_main\(\) \{[\s\S]*?\r?\n\}\r?\n\r?\n/,
				"",
			);
			// Truncate the retired OmpCompatSource + omp-compat-vectors.json test sections at EOF.
			const marker = "\n// ---- OmpCompatSource";
			const markerIdx = updated.indexOf(marker);
			if (markerIdx >= 0) {
				updated = `${updated.slice(0, markerIdx)}\n`;
			}
			return updated;
		},
	},

	// --- 4. Rust tauri-shell: remove deleted legacy_user_data.rs wiring ---
	{
		id: "retire-tauri-shell-legacy-user-data",
		path: "native/momo/crates/tauri-shell/src/main.rs",
		step: 1,
		category: "legacy-migration",
		description:
			"Remove retired `mod legacy_user_data;` declaration and startup migration call in tauri-shell/src/main.rs.",
		transform: content => {
			let updated = content;
			updated = updated.replace(/^[ \t]*mod legacy_user_data;\r?\n/gm, "");
			updated = updated.replace(
				/[ \t]*let \(user_data, migrate_legacy\) = match startup::user_data_override\(\r?\n[ \t]*&args,\r?\n[ \t]*std::env::var_os\(startup::USER_DATA_ENV\)\.as_deref\(\),\r?\n[ \t]*\) \{\r?\n[ \t]*Some\(path\) => \(path, false\),\r?\n[ \t]*None => \(\r?\n[ \t]*startup::default_user_data\(&app_data\),\r?\n[ \t]*app_data\.is_absolute\(\),\r?\n[ \t]*\),\r?\n[ \t]*\};/,
				[
					"    let user_data = startup::user_data_override(",
					"        &args,",
					"        std::env::var_os(startup::USER_DATA_ENV).as_deref(),",
					"    )",
					"    .unwrap_or_else(|| startup::default_user_data(&app_data));",
				].join("\n"),
			);
			updated = updated.replace(
				/[ \t]*let migration = if migrate_legacy \{\r?\n[ \t]*legacy_user_data::migrate\(&user_data\)\r?\n[ \t]*\} else \{\r?\n[ \t]*None\r?\n[ \t]*\};\r?\n[ \t]*open_start_log\(\)\?;\r?\n[ \t]*if let Some\(message\) = &migration \{\r?\n[ \t]*log::log\("user-data-migration", json!\(\{ "message": message \}\)\);\r?\n[ \t]*\}/,
				"    open_start_log()?;",
			);
			updated = updated.replace(
				/[ \t]*if let Some\(message\) = migration \{\r?\n[ \t]*facts\["legacyUserDataMigration"\] = Value::String\(message\);\r?\n[ \t]*\}\r?\n/,
				"",
			);
			return updated;
		},
	},

	// --- 5. Rust shell build script: stop reading deleted last-electron.json ---
	{
		id: "retire-shell-last-electron-build",
		path: "native/momo/crates/shell/build/last_electron.rs",
		step: 1,
		category: "legacy-migration",
		description:
			"Emit empty MOMO_LAST_ELECTRON_TAG without reading deleted last-electron.json or panicking on macOS.",
		transform: () =>
			[
				"pub fn emit(_file: &str) {",
				"    // Momo starts directly on Tauri 2 at v0.1.0 with no legacy Electron rollback target.",
				'    println!("cargo:rustc-env=MOMO_LAST_ELECTRON_TAG=");',
				"}",
				"",
			].join("\n"),
	},

	// --- 6. scripts/shell-move/constants.ts: remove deleted last-electron.json import ---
	{
		id: "retire-shell-move-constants-last-electron",
		path: "scripts/shell-move/constants.ts",
		step: 1,
		category: "legacy-migration",
		description: "Remove dangling last-electron.json import in scripts/shell-move/constants.ts.",
		transform: content => {
			let updated = content;
			updated = updated.replace(
				/^import lastElectron from "\.\.\/\.\.\/native\/(?:ompdesk|momo)\/crates\/shell\/last-electron\.json";\r?\n/m,
				"",
			);
			updated = updated.replace(
				/\/\*\* Keep both historical update contracts and the pinned final Electron release\. \*\/\r?\nexport const RELEASED_TAG = process\.env\.OMP_MOVE_RELEASED_TAG \?\? lastElectron\.tag;\r?\nif \(!\["v0\.127\.0", "v0\.128\.0", lastElectron\.tag\]\.includes\(RELEASED_TAG\)\)\r?\n\tthrow new Error\(`Unsupported released Electron baseline: \$\{RELEASED_TAG\}`\);/,
				[
					"/** Default Momo Tauri release baseline tag (no legacy Electron baseline). */",
					'export const DEFAULT_RELEASED_TAG = "v0.1.0";',
					"export const RELEASED_TAG = process.env.OMP_MOVE_RELEASED_TAG ?? DEFAULT_RELEASED_TAG;",
					"if (!/^v\\d+\\.\\d+\\.\\d+$/.test(RELEASED_TAG))",
					`\tthrow new Error(\`Unsupported released baseline tag: \${RELEASED_TAG}\`);`,
				].join("\n"),
			);
			return updated;
		},
	},

	// --- 7. scripts/shell-move/shell-move.test.ts: remove deleted last-electron.json & shell-batch-checks.yml references ---
	{
		id: "retire-shell-move-test-last-electron",
		path: "scripts/shell-move/shell-move.test.ts",
		step: 1,
		category: "legacy-migration",
		description:
			"Remove dangling last-electron.json import and deleted shell-batch-checks.yml assertions in scripts/shell-move/shell-move.test.ts.",
		transform: content => {
			let updated = content;
			updated = updated.replace(
				/^import lastElectron from "\.\.\/\.\.\/native\/(?:ompdesk|momo)\/crates\/shell\/last-electron\.json";\r?\n/m,
				"",
			);
			updated = updated.replace(
				/import \{ TEST_GUID, TEST_SHORTCUT \} from "\.\/constants";/,
				'import { DEFAULT_RELEASED_TAG, TEST_GUID, TEST_SHORTCUT } from "./constants";',
			);
			updated = updated.replace(
				/for \(const tag of \["v0\.127\.0", "v0\.128\.0", lastElectron\.tag\]\) \{/,
				"for (const tag of [DEFAULT_RELEASED_TAG]) {",
			);
			updated = updated.replace(
				/rejects\.toThrow\("Unsupported released Electron baseline"\)/,
				'rejects.toThrow("Unsupported released baseline tag")',
			);
			updated = updated.replace(
				/[ \t]*\/\/ Every job of the subset runs both modes[^\r\n]*\r?\n[ \t]*const workflow = read\("\.github\/workflows\/shell-batch-checks\.yml"\);\r?\n[ \t]*expect\(workflow\)\.toContain\("mode: \[installer, feed\]"\);\r?\n[ \t]*expect\(workflow\)\.toContain\("only == 'win-update-real'"\);\r?\n/m,
				"",
			);
			return updated;
		},
	},

	// --- 7b. scripts/ci-run.ts & src/main/ci-queue.test.ts: remove retired shell-batch-checks.yml references ---
	{
		id: "retire-ci-run-shell-batch-checks",
		path: "scripts/ci-run.ts",
		step: 1,
		category: "legacy-migration",
		description: "Remove retired shell-batch-checks workflow from scripts/ci-run.ts WORKFLOWS map.",
		transform: content => content.replace(/^[ \t]*"shell-batch-checks": \(\) => true,\r?\n/gm, ""),
	},
	{
		id: "retire-ci-queue-test-shell-batch-checks",
		path: "src/main/ci-queue.test.ts",
		step: 1,
		category: "legacy-migration",
		description:
			"Remove retired shell-batch-checks.yml expectations and workflow reads in src/main/ci-queue.test.ts.",
		transform: content => {
			let updated = content;
			updated = updated.replace(/^[ \t]*"shell-batch-checks\.yml:[^"]+",\r?\n/gm, "");
			updated = updated.replace(
				/[ \t]*it\("keeps distinct shell gates on one ref in separate groups and compares their own receipts for reuse", \(\) => \{\r?\n[\s\S]*?\r?\n[ \t]*\}\);\r?\n\r?\n/,
				"",
			);
			updated = updated.replace(
				/expect\(run\(\["shell-batch-checks", "--ref", "unlisted"\]\)\.status\)\.toBe\(0\);/,
				'expect(run(["ci", "--ref", "unlisted", "-f", "mac=true"]).status).toBe(0);',
			);
			updated = updated.replace(
				/expect\(run\(\["shell-batch-checks\.yml", "--ref", "main"\]\)\.status\)\.toBe\(0\);/,
				'expect(run(["ci.yml", "--ref", "main", "-f", "mac=true"]).status).toBe(0);',
			);
			return updated;
		},
	},
	{
		id: "retire-supply-chain-test-omp-latest",
		path: "src/main/supply-chain.test.ts",
		step: 1,
		category: "omp-compat",
		description: "Remove retired omp-latest.yml expectations in src/main/supply-chain.test.ts.",
		transform: content =>
			content
				.replace(
					/expect\(\[\.\.\.new Set\(other\)\]\.sort\(\)\)\.toEqual\(\["omp-latest\.yml", "omp-vitest\.yml"\]\);/,
					'expect([...new Set(other)].sort()).toEqual(["omp-vitest.yml"]);',
				)
				.replace(
					/expect\(\[\.\.\.new Set\(callers\)\]\)\.toEqual\(\["omp-latest\.yml"\]\);/,
					"expect([...new Set(callers)]).toEqual([]);",
				),
	},

	// --- 8. scripts/release-keep.test.ts: stop reading deleted last-electron.json ---
	{
		id: "retire-release-keep-test-last-electron",
		path: "scripts/release-keep.test.ts",
		step: 1,
		category: "legacy-migration",
		description: "Remove deleted last-electron.json lookup in scripts/release-keep.test.ts.",
		transform: content =>
			content.replace(
				/^[ \t]*const lastElectron = "native\/(?:ompdesk|momo)\/crates\/shell\/last-electron\.json";\r?\n[ \t]*note\(\(JSON\.parse\(readFileSync\(join\(ROOT, lastElectron\), "utf8"\)\) as \{ tag: string \}\)\.tag, lastElectron\);\r?\n/m,
				"",
			),
	},

	// --- 9. scripts/omp-bump/latest.ts: remove deleted omp-compat / compat / compat-run imports ---
	{
		id: "retire-omp-bump-latest-compat",
		path: "scripts/omp-bump/latest.ts",
		step: 1,
		category: "omp-compat",
		description: "Remove deleted omp-compat, compat, and compat-run imports in scripts/omp-bump/latest.ts.",
		transform: content => {
			let updated = content;
			updated = updated.replace(
				/^import \{ OMP_COMPAT_BRANCH, OMP_COMPAT_FILE, type OmpCompatList, parseOmpCompat \} from "\.\.\/\.\.\/src\/shared\/omp-compat";\r?\n/m,
				"",
			);
			updated = updated.replace(/^import \{ gitIn, readCompat \} from "\.\/compat";\r?\n/m, "");
			updated = updated.replace(/^import \{ DAILY_CRON, planTargets \} from "\.\/compat-run";\r?\n/m, "");
			updated = updated.replace(
				/[ \t]*const releases: unknown = JSON\.parse\(env\("RELEASES"\)\);\r?\n[\s\S]*?const targets = planTargets\(\{[\s\S]*?\}\);\r?\n/,
				'	const onMain = process.env.GITHUB_REF === "refs/heads/main";\n',
			);
			updated = updated.replace(/runs: targets\.main,/g, "runs: true,");
			updated = updated.replace(
				/const lines = Object\.entries\(\{ \.\.\.plan, \.\.\.targets \}\)\.map\(/,
				"const lines = Object.entries(plan).map(",
			);
			updated = updated.replace(
				/[ \t]*if \(process\.env\.GITHUB_STEP_SUMMARY\) \{\r?\n[ \t]*const tests = \[targets\.release[\s\S]*?\r?\n[ \t]*\}\r?\n/,
				[
					"\tif (process.env.GITHUB_STEP_SUMMARY) {",
					`\t\tappendFileSync(process.env.GITHUB_STEP_SUMMARY, \`omp \${latest}: testing this ref\\n\`);`,
					"\t}",
					"",
				].join("\n"),
			);
			return updated;
		},
	},

	// --- 10. src/main/update-release.test.ts: remove deleted v0.131.0 frozen fixture import ---
	{
		id: "retire-update-release-test-frozen",
		path: "src/main/update-release.test.ts",
		step: 1,
		category: "legacy-migration",
		description: "Remove deleted v0.131.0 frozen fixture import in src/main/update-release.test.ts.",
		transform: content => {
			let updated = content;
			updated = updated.replace(
				/^import \* as frozen from "\.\/update-release\.fixtures\/v0\.131\.0\/update-release";\r?\n/m,
				[
					"interface GitHubReleaseAsset {",
					"\tid: number;",
					"\tname: string;",
					"\tsize: number;",
					"\turl: string;",
					"}",
					"",
					"interface GitHubRelease {",
					"\ttag_name: string;",
					"\tname: string | null;",
					"\tbody: string | null;",
					"\tdraft: boolean;",
					"\tprerelease: boolean;",
					"\tassets: GitHubReleaseAsset[];",
					"}",
					"",
				].join("\n"),
			);
			updated = updated.replace(
				/const release = \(overrides: Partial<frozen\.GitHubRelease> = \{\}\): frozen\.GitHubRelease =>/,
				"const release = (overrides: Partial<GitHubRelease> = {}): GitHubRelease =>",
			);
			updated = updated.replace(
				/describe\("release resolution through the core", \(\) => \{\r?\n[\s\S]*?\r?\n\}\);\r?\n\r?\ninterface ReleaseWorkflow \{/,
				[
					'describe("release resolution through the core", () => {',
					"\tit.each([",
					'\t\t["one stable release", stable, false, METADATA.version, NOTES],',
					'\t\t["the newest non-draft prerelease", [draft, stable, pre], true, "0.19.0-beta", ""],',
					'\t\t["the newest stable without a prerelease", [draft, stable], true, METADATA.version, NOTES],',
					'\t] as const)("selects %s with expected notes, hash, size and asset URL", async (_name, payload, prereleases, version, notes) => {',
					'\t\tfor (const platform of ["windows", "mac"] as const) {',
					"\t\t\tconst resolved = await resolvePlatformRelease(JSON.stringify(payload), platform, prereleases);",
					"\t\t\texpect(resolved.version).toBe(version);",
					"\t\t\texpect(resolved.notes).toBe(notes);",
					"\t\t\texpect(resolved.file.name).toBe(UPDATE_ASSETS[platform]);",
					'\t\t\tif (platform === "mac") {',
					`\t\t\t\texpect(resolved).toMatchObject({ macDownloadName: \`momo-\${version}-arm64.dmg\`, minimumSystemVersion: "23.0.0" });`,
					"\t\t\t}",
					"\t\t}",
					"\t});",
					"",
					"\tconst malformedFile = (patch: Record<string, unknown>) =>",
					"\t\trelease({",
					"\t\t\tbody: comment({ ...METADATA, files: { ...METADATA.files, mac: { ...METADATA.files.mac, ...patch } } }),",
					"\t\t});",
					"\tit.each([",
					'\t\t["missing body", release({ body: null }), false],',
					'\t\t["missing comment", release({ body: NOTES }), false],',
					`\t\t["duplicate comment", release({ body: \`\${comment(METADATA)}\\n\${comment(METADATA)}\` }), false],`,
					'\t\t["invalid JSON", release({ body: "<!-- momo-update {not json} -->" }), false],',
					'\t\t["invalid JSON in an unknown field", release({ body: \'<!-- momo-update {"unused":[1,]} -->\' }), false],',
					'\t\t["invalid metadata shape", release({ body: comment({}) }), false],',
					'\t\t["invalid semver", release({ body: comment({ ...METADATA, version: "latest" }) }), false],',
					'\t\t["renamed installer", malformedFile({ name: "renamed.dmg" }), false],',
					'\t\t["invalid digest", malformedFile({ sha512: createHash("sha512").update("mac").digest("hex") }), false],',
					'\t\t["multiple invalid fields", malformedFile({ name: false, size: -0.5, sha512: "bad" }), false],',
					'\t\t["wrong tag", release({ tag_name: "v0.18.1" }), false],',
					'\t\t["missing asset", release({ assets: [] }), false],',
					'\t\t["wrong size", release({ assets: stable.assets.map(a => ({ ...a, size: a.size + 1 })) }), false],',
					"\t\t[",
					'\t\t\t"no Mac installer",',
					"\t\t\trelease({ body: comment({ ...METADATA, files: { windows: METADATA.files.windows } }) }),",
					"\t\t\tfalse,",
					"\t\t],",
					'\t\t["only drafts", [draft], true],',
					'\t\t["unexpected release", { message: "Bad credentials" }, false],',
					'\t\t["unexpected release list", stable, true],',
					'\t\t["invalid unselected list member", [pre, { ...draft, assets: [null] }], true],',
					'\t] as const)("rejects malformed feed for %s", async (_name, payload, prereleases) => {',
					'\t\tawait expect(resolvePlatformRelease(JSON.stringify(payload), "mac", prereleases)).rejects.toBeInstanceOf(',
					"\t\t\tReleaseFeedError,",
					"\t\t);",
					"\t});",
					"});",
					"",
					"interface ReleaseWorkflow {",
				].join("\n"),
			);
			return updated;
		},
	},

	// --- 11. CI workflows & shell scripts referencing deleted files ---
	{
		id: "retire-mac-checks-webkit-store",
		path: ".github/workflows/mac-checks.yml",
		step: 1,
		category: "legacy-migration",
		description: "Remove retired webkit-store-mac.sh step in .github/workflows/mac-checks.yml.",
		transform: content =>
			content.replace(
				/[ \t]*# The update from the released Tauri app keeps the page's WebKit store[\s\S]*?run: bash scripts\/shell-move\/webkit-store-mac\.sh dist\/mac-arm64\/(?:OMPdesk|Momo)\.app\r?\n/,
				"",
			),
	},
	{
		id: "retire-win-update-real-last-electron",
		path: ".github/actions/win-update-real/action.yml",
		step: 1,
		category: "legacy-migration",
		description: "Stop reading deleted last-electron.json in win-update-real action.",
		transform: content =>
			content.replace(
				/tag=\$\(jq -er \.tag native\/(?:ompdesk|momo)\/crates\/shell\/last-electron\.json\)/g,
				`tag="\${MOMO_BASELINE_TAG:-v0.1.0}"`,
			),
	},
	{
		id: "retire-move-mac-last-electron",
		path: "scripts/shell-move/move-mac.sh",
		step: 1,
		category: "legacy-migration",
		description: "Stop reading deleted last-electron.json in scripts/shell-move/move-mac.sh.",
		transform: content =>
			content
				.replace(
					/LAST_ELECTRON_TAG=\$\(jq -er \.tag "\$REPO\/native\/(?:ompdesk|momo)\/crates\/shell\/last-electron\.json"\) \|\| exit 1/g,
					'LAST_ELECTRON_TAG="v0.1.0"',
				)
				.replace(
					/case "\$SOURCE_TAG" in v0\.127\.0\|v0\.128\.0\|"\$LAST_ELECTRON_TAG"\) ;; \*\) echo "unsupported released tag: \$SOURCE_TAG"; exit 1 ;; esac/,
					'case "$SOURCE_TAG" in v[0-9]*.[0-9]*.[0-9]*) ;; *) echo "unsupported released tag: $SOURCE_TAG"; exit 1 ;; esac',
				),
	},
	{
		id: "retire-ci-assisted-installer-and-omp-latest",
		path: ".github/workflows/ci.yml",
		step: 1,
		category: "legacy-migration",
		description: "Remove retired omp-latest.yml path filter and assisted-installer.yml build step in ci.yml.",
		transform: content =>
			content
				.replace(/, "\.github\/workflows\/omp-latest\.yml"/g, "")
				.replace(
					/[ \t]*bunx electron-builder --config scripts\/shell-move\/assisted-installer\.yml --prepackaged dist\/win-unpacked --win --x64 --publish never\r?\n[ \t]*cp dist\/assisted-fixture\/legacy-assisted-fixture\.exe legacy-setup\.exe\r?\n/g,
					'            cp "dist/momo-$(node -p \'require("./package.json").version\')-setup.exe" legacy-setup.exe\n',
				),
	},
	{
		id: "retire-mac-main-omp-latest",
		path: ".github/workflows/mac-main.yml",
		step: 1,
		category: "omp-compat",
		description: "Remove retired omp-latest.yml from paths-ignore in mac-main.yml.",
		transform: content => content.replace(/, "\.github\/workflows\/omp-latest\.yml"/g, ""),
	},

	// --- 12. Clean retired seucode & omp-compat references in comments, e2e & docs ---
	{
		id: "retire-agents-md-seucode",
		path: "AGENTS.md",
		step: 1,
		category: "legacy-migration",
		description: "Remove retired seucode profile migration bullet from AGENTS.md.",
		transform: content =>
			content.replace(/^- On first launch the Tauri shell moves the pre-rename `seucode` profile[^\r\n]*\r?\n/m, ""),
	},
	{
		id: "retire-native-rust-rule-legacy-and-compat",
		path: ".omp/rules/native-rust.md",
		step: 1,
		category: "legacy-migration",
		description: "Remove retired seucode migration and omp-compat cache entries from .omp/rules/native-rust.md.",
		transform: content =>
			content
				.replace(/^- \*\*Default profile migration\.\*\* The primary Tauri shell moves `seucode`[^\r\n]*\r?\n/m, "")
				.replace(/^- \*\*4c, verified omp cache\.\*\* [^\r\n]*\r?\n/m, "")
				.replace(/, `omp-compat-source\.ts`/g, ""),
	},
	{
		id: "retire-e2e-ci-rule-omp-compat",
		path: ".omp/rules/e2e-ci-windows.md",
		step: 1,
		category: "omp-compat",
		description: "Remove retired omp-compat hourly workflow bullet from .omp/rules/e2e-ci-windows.md.",
		transform: content =>
			content.replace(
				/^[ \t]*- \*\*A new omp is verified against the newest release within the hour[^\r\n]*\r?\n/m,
				"",
			),
	},
	{
		id: "retire-machine-setup-rule-omp-compat",
		path: ".omp/rules/machine-setup-updates.md",
		step: 1,
		category: "omp-compat",
		description: "Clean retired omp-compat branch/file references in .omp/rules/machine-setup-updates.md.",
		transform: content =>
			content
				.replace(/^[ \t]*- \*\*The verified list\*\* \(`omp-compat\.json`[^\r\n]*\r?\n/m, "")
				.replace(/^[ \t]*- \*\*The branch is protected against deletion and force pushes\*\*[^\r\n]*\r?\n/m, "")
				.replace(/ \(`src\/shared\/omp-compat\.ts`\)/g, "")
				.replace(/ `src\/shared\/omp-compat\.test\.ts` \([^)]*\);/g, "")
				.replace(/ `omp-compat-source\.test\.ts` \([^)]*\);/g, ""),
	},
	{
		id: "retire-open-work-doc-omp-compat",
		path: "docs/open-work.md",
		step: 1,
		category: "omp-compat",
		description: "Remove retired omp-compat branch note in docs/open-work.md.",
		transform: content =>
			content.replace(
				/; the omp-compat branch is protected from deletion\/force push but any writer with repo access can write it \(the app reads it strictly\)/g,
				"",
			),
	},
	{
		id: "retire-rust-node-removal-doc-omp-compat",
		path: "docs/rust-node-removal.md",
		step: 1,
		category: "omp-compat",
		description: "Clean retired omp-compat-source.ts references in docs/rust-node-removal.md.",
		transform: content => content.replace(/, `omp-compat-source\.ts`(?: \(\d+\))?/g, ""),
	},
	{
		id: "retire-desktop-prefs-omp-compat-comment",
		path: "src/shared/desktop-prefs.ts",
		step: 1,
		category: "omp-compat",
		description: "Clean retired src/shared/omp-compat.ts comment in src/shared/desktop-prefs.ts.",
		transform: content => content.replace(/ \(src\/shared\/omp-compat\.ts\)/g, ""),
	},
	{
		id: "retire-omp-update-omp-compat-comment",
		path: "src/shared/omp-update.ts",
		step: 1,
		category: "omp-compat",
		description: "Clean retired src/shared/omp-compat.ts comment in src/shared/omp-update.ts.",
		transform: content => content.replace(/ \(the verified list, src\/shared\/omp-compat\.ts\)/g, ""),
	},
	{
		id: "retire-e2e-omp-auto-update-compat",
		path: "e2e/omp-auto-update.e2e.ts",
		step: 1,
		category: "omp-compat",
		description: "Clean retired omp-compat branch comment and fixture filename in e2e/omp-auto-update.e2e.ts.",
		transform: content =>
			content
				.replace(/`omp-compat` branch/g, "verified-list fixture")
				.replace(/"omp-compat\.json"/g, '"omp-verified.json"'),
	},
];

/**
 * Prioritized, deterministic content replacement rules.
 * Specific compound patterns run first; case-preserving product sweeps run last.
 * All PROTECTED_LITERALS are masked prior to applying these rules and restored verbatim after.
 */
export const CONTENT_RULES: readonly ContentRule[] = [
	// --- 1. Repository slugs & stale org-transfer URLs ---
	{
		id: "repo-slug-stale-user",
		step: 3,
		category: "repo-slug",
		description: "Replace stale SeuPut0705/ompdesk repo URLs (including launcher.rs) with seuput-inc/momo.",
		pattern: /SeuPut0705\/ompdesk\b/g,
		replacement: "seuput-inc/momo",
	},
	{
		id: "repo-slug-org",
		step: 3,
		category: "repo-slug",
		description: "Replace seuput-inc/ompdesk with seuput-inc/momo (companion ompdesk-formal-tools is masked).",
		pattern: /seuput-inc\/ompdesk(?![-a-zA-Z0-9])/g,
		replacement: "seuput-inc/momo",
	},
	{
		id: "ai-memory-legacy-project",
		step: 1,
		category: "repo-slug",
		description: "Replace legacy seuput0705-ompdesk project slug with momo.",
		pattern: /\bseuput0705-ompdesk\b/g,
		replacement: "momo",
	},

	// --- 2. Bundle IDs, AUMIDs, App Bundles, Executables, Installers & Signing ---
	{
		id: "bundle-id-aumid",
		step: 3,
		category: "installer-bundle",
		description: "Replace com.seuput.ompdesk bundle ID and Windows AUMID (including suffixes).",
		pattern: /com\.seuput\.ompdesk/g,
		replacement: "com.seuput.momo",
	},
	{
		id: "macos-app-bundle",
		step: 3,
		category: "installer-bundle",
		description: "Replace OMPdesk.app with Momo.app.",
		pattern: /OMPdesk\.app\b/g,
		replacement: "Momo.app",
	},
	{
		id: "windows-exe",
		step: 3,
		category: "installer-bundle",
		description: "Replace OMPdesk.exe (and mixed-case OMPDesk.exe) with Momo.exe.",
		pattern: /OMP[Dd]esk\.exe\b/g,
		replacement: "Momo.exe",
	},
	{
		id: "release-asset-dmg",
		step: 3,
		category: "installer-bundle",
		description: "Replace ompdesk-mac-arm64.dmg release asset name.",
		pattern: /ompdesk-mac-arm64\.dmg\b/g,
		replacement: "momo-mac-arm64.dmg",
	},
	{
		id: "release-asset-exe",
		step: 3,
		category: "installer-bundle",
		description: "Replace ompdesk-windows-setup.exe release asset name.",
		pattern: /ompdesk-windows-setup\.exe\b/g,
		replacement: "momo-windows-setup.exe",
	},
	{
		id: "macos-signing-cn",
		step: 8,
		category: "installer-bundle",
		description: "Replace macOS code-signing identity common name OMPdesk Code Signing -> Momo Code Signing.",
		pattern: /OMPdesk Code Signing/g,
		replacement: "Momo Code Signing",
	},
	{
		id: "macos-signing-dir",
		step: 3,
		category: "data-paths",
		description: "Replace ~/.ompdesk-signing and ompdesk-signing.p12 with Momo signing paths.",
		pattern: /\.ompdesk-signing/g,
		replacement: ".momo-signing",
	},
	{
		id: "macos-signing-p12",
		step: 3,
		category: "data-paths",
		description: "Replace ompdesk-signing.p12 with momo-signing.p12.",
		pattern: /ompdesk-signing\.p12\b/g,
		replacement: "momo-signing.p12",
	},
	{
		id: "update-metadata-marker",
		step: 3,
		category: "installer-bundle",
		description: "Replace <!-- ompdesk-update release metadata comment marker.",
		pattern: /<!--\s*ompdesk-update\b/g,
		replacement: "<!-- momo-update",
	},
	{
		id: "update-error-codes",
		step: 3,
		category: "installer-bundle",
		description: "Replace ERR_OMPDESK_* update error codes with ERR_MOMO_*.",
		pattern: /\bERR_OMPDESK_/g,
		replacement: "ERR_MOMO_",
	},

	// --- 3. URL Schemes, Internal Origins, Headers, Cookies, Subprotocol & SW Caches ---
	{
		id: "internal-origin",
		step: 3,
		category: "schemes-protocols",
		description: "Replace internal app origin app://ompdesk with app://momo.",
		pattern: /app:\/\/ompdesk\b/g,
		replacement: "app://momo",
	},
	{
		id: "media-scheme",
		step: 3,
		category: "schemes-protocols",
		description:
			"Replace omp-media scheme, host (omp-media.localhost), registrations, and URLs with momo-media in lockstep with CSP.",
		pattern: /\bomp-media\b/g,
		replacement: "momo-media",
	},
	{
		id: "media-scheme-tamper-test",
		step: 3,
		category: "schemes-protocols",
		description: "Update tampered media URL test literal url=omp-mediB -> url=momo-mediB.",
		pattern: /\burl=omp-mediB\b/g,
		replacement: "url=momo-mediB",
		includePaths: ["native/momo/crates/tauri-shell/src/preview_protocol/tests.rs"],
	},
	{
		id: "import-header",
		step: 3,
		category: "schemes-protocols",
		description: "Replace internal X-Ompdesk-Import HTTP header.",
		pattern: /\bX-Ompdesk-Import\b/g,
		replacement: "X-Momo-Import",
	},
	{
		id: "file-drag-mime",
		step: 3,
		category: "schemes-protocols",
		description: "Replace internal application/x-ompdesk-file drag MIME type.",
		pattern: /application\/x-ompdesk-file\b/g,
		replacement: "application/x-momo-file",
	},
	{
		id: "web-cookie",
		step: 3,
		category: "schemes-protocols",
		description: "Replace __Host-ompdesk mobile web cookie name.",
		pattern: /__Host-ompdesk\b/g,
		replacement: "__Host-momo",
	},
	{
		id: "ws-subprotocol",
		step: 3,
		category: "schemes-protocols",
		description: "Replace ompdesk.v1 WebSocket subprotocol.",
		pattern: /\bompdesk\.v1\b/g,
		replacement: "momo.v1",
	},
	{
		id: "pwa-indexeddb",
		step: 3,
		category: "schemes-protocols",
		description: "Replace ompdesk-device IndexedDB name.",
		pattern: /\bompdesk-device\b/g,
		replacement: "momo-device",
	},
	{
		id: "sw-cache-shell-prefix",
		step: 3,
		category: "schemes-protocols",
		description: "Replace PWA service worker shell cache prefix omp-shell- -> momo-shell-.",
		pattern: /\bomp-shell-/g,
		replacement: "momo-shell-",
		includePaths: SW_CACHE_FILES,
	},
	{
		id: "sw-cache-assets-prefix",
		step: 3,
		category: "schemes-protocols",
		description: "Replace PWA service worker runtime asset cache prefix omp-assets- -> momo-assets-.",
		pattern: /\bomp-assets-/g,
		replacement: "momo-assets-",
		includePaths: SW_CACHE_FILES,
	},
	{
		id: "os-deeplink-url",
		step: 3,
		category: "schemes-protocols",
		description: "Replace OS deep-link protocol omp:// -> momo:// (stock omp://*.md doc URIs are masked).",
		pattern: /\bomp:\/\//g,
		replacement: "momo://",
		includePaths: OS_DEEPLINK_FILES,
	},
	{
		id: "deeplink-protocol-check",
		step: 3,
		category: "schemes-protocols",
		description: 'Update web deep-link URL protocol guard `parsed.protocol !== "omp:"` -> `"momo:"`.',
		pattern: /parsed\.protocol\s*!==\s*"omp:"/g,
		replacement: 'parsed.protocol !== "momo:"',
		includePaths: ["src/renderer/web/deep-link.ts"],
	},
	{
		id: "tauri-entry-link-scheme",
		step: 3,
		category: "schemes-protocols",
		description: 'Update Tauri desktop deep-link scheme guard `LINK_SCHEME: &str = "omp"` -> `"momo"` in entry.rs.',
		pattern: /const LINK_SCHEME:\s*&str\s*=\s*"omp";/g,
		replacement: 'const LINK_SCHEME: &str = "momo";',
		includePaths: ["native/momo/crates/tauri-shell/src/entry.rs"],
	},
	{
		id: "macos-plist-url-scheme",
		step: 3,
		category: "schemes-protocols",
		description: 'Update CFBundleURLSchemes: ["omp"] -> ["momo"] in mac-bundle-info.cjs.',
		pattern: /CFBundleURLSchemes:\s*\["omp"\]/g,
		replacement: 'CFBundleURLSchemes: ["momo"]',
		includePaths: ["scripts/mac-bundle-info.cjs"],
	},
	{
		id: "macos-after-pack-scheme-check",
		step: 3,
		category: "schemes-protocols",
		description:
			'Update macOS bundle scheme assertion `schemes.includes("omp")` -> `schemes.includes("momo")` in after-pack.cjs.',
		pattern: /schemes\.includes\("omp"\)/g,
		replacement: 'schemes.includes("momo")',
		includePaths: ["scripts/after-pack.cjs"],
	},
	{
		id: "macos-tauri-smoke-plist-scheme",
		step: 3,
		category: "schemes-protocols",
		description: "Update Info.plist CFBundleURLSchemes XML entry omp -> momo in tauri-native-smoke.ts.",
		pattern: /<key>CFBundleURLSchemes<\/key><array><string>omp<\/string><\/array>/g,
		replacement: "<key>CFBundleURLSchemes</key><array><string>momo</string></array>",
		includePaths: ["scripts/tauri-native-smoke.ts"],
	},
	{
		id: "windows-builder-protocol",
		step: 3,
		category: "schemes-protocols",
		description: "Update Windows NSIS protocol registration from omp to momo in electron-builder.win.yml.",
		pattern: /protocols:\r?\n\s*- name: omp\r?\n\s*schemes:\r?\n\s*- omp\b/g,
		replacement: "protocols:\n  - name: momo\n    schemes:\n      - momo",
		includePaths: ["electron-builder.win.yml"],
	},
	{
		id: "windows-classes-scheme-path",
		step: 3,
		category: "schemes-protocols",
		description: "Update Windows HKCU\\Software\\Classes\\omp protocol registry key paths to momo.",
		pattern: /(HKCU\\\\?Software\\\\?Classes\\\\?)omp\b/g,
		replacement: "$1momo",
		includePaths: ["scripts/shell-move/"],
	},
	{
		id: "release-workflow-plist-scheme-check",
		step: 3,
		category: "schemes-protocols",
		description: "Update Info.plist URL scheme assertion `grep -Fx omp` -> `grep -Fx momo` in release.yml.",
		pattern: /grep -Fx omp\b/g,
		replacement: "grep -Fx momo",
		includePaths: [".github/workflows/release.yml"],
	},
	{
		id: "release-assets-plist-scheme-check",
		step: 3,
		category: "schemes-protocols",
		description: "Update Info.plist URL scheme assertion in scripts/shell-move/release-assets.sh.",
		pattern: /grep -Fxq omp\b/g,
		replacement: "grep -Fxq momo",
		includePaths: ["scripts/shell-move/release-assets.sh"],
	},
	{
		id: "packaging-config-scheme-test",
		step: 3,
		category: "schemes-protocols",
		description:
			'Update URL scheme test expectations `.toContain("omp")` -> `.toContain("momo")` in packaging-config.test.ts.',
		pattern: /(\.(?:schemes|CFBundleURLSchemes)[^;\n]*?\.toContain\()"omp"\)/g,
		replacement: '$1"momo")',
		includePaths: ["src/main/packaging-config.test.ts"],
	},
	{
		id: "packaging-config-scheme-regex",
		step: 3,
		category: "schemes-protocols",
		description:
			"Update escaped deep-link error regex `/no omp:\\/\\/ scheme/` -> `/no momo:\\/\\/ scheme/` in packaging-config.test.ts.",
		pattern: /\/no omp:\\\/\\\/ scheme\//g,
		replacement: "/no momo:\\/\\/ scheme/",
		includePaths: ["src/main/packaging-config.test.ts"],
	},
	{
		id: "packaging-config-scheme-label",
		step: 3,
		category: "schemes-protocols",
		description: 'Update test case label `"no omp scheme"` -> `"no momo scheme"` in packaging-config.test.ts.',
		pattern: /"no omp scheme"/g,
		replacement: '"no momo scheme"',
		includePaths: ["src/main/packaging-config.test.ts"],
	},

	// --- 4. Environment Variables (sole OMP_GUI_* rename + all 142 OMPDESK_*) ---
	{
		id: "env-omp-gui-roles",
		step: 3,
		category: "env-vars",
		description: "Rename the sole OMP_GUI_* env var containing OMPDESK: OMP_GUI_OMPDESK_ROLES -> OMP_GUI_MOMO_ROLES.",
		pattern: /\bOMP_GUI_OMPDESK_ROLES\b/g,
		replacement: "OMP_GUI_MOMO_ROLES",
	},
	{
		id: "env-ompdesk-prefix",
		step: 3,
		category: "env-vars",
		description: "Rename all 142 OMPDESK_* environment variables and constants to MOMO_*.",
		pattern: /\bOMPDESK_/g,
		replacement: "MOMO_",
	},

	// --- 5. Rust Workspaces, Crates, Binaries, Staged Dirs & Builtin Skills ---
	{
		id: "rust-workspace-posix",
		step: 2,
		category: "rust-workspace",
		description: "Rename native/ompdesk workspace paths to native/momo.",
		pattern: /native\/ompdesk\b/g,
		replacement: "native/momo",
	},
	{
		id: "rust-workspace-win",
		step: 2,
		category: "rust-workspace",
		description: "Rename Windows native\\ompdesk workspace paths to native\\momo.",
		pattern: /native\\ompdesk\b/g,
		replacement: "native\\momo",
	},
	{
		id: "memory-manifest-path",
		step: 2,
		category: "rust-workspace",
		description: "Rename native/memory/ompdesk.json references to native/memory/momo.json.",
		pattern: /native\/memory\/ompdesk\.json\b/g,
		replacement: "native/memory/momo.json",
	},
	{
		id: "staged-bin-dirs",
		step: 2,
		category: "rust-workspace",
		description: "Rename staged native binary directories resources/ompdesk-{bin,tauri,shell}.",
		pattern: /resources\/ompdesk-(bin|tauri|shell)\b/g,
		replacement: "resources/momo-$1",
	},
	{
		id: "rust-crate-bin-names",
		step: 2,
		category: "rust-workspace",
		description:
			"Rename Rust crate and binary names (ompdesk-{cli,core,checks,sysproxy,shell-preview,shell,tauri-shell,tauri,launcher}).",
		pattern: /\bompdesk-(cli|core|checks|sysproxy|shell-preview|shell|tauri-shell|tauri|launcher)\b/g,
		replacement: "momo-$1",
	},
	{
		id: "rust-crate-lib-idents",
		step: 2,
		category: "rust-workspace",
		description: "Rename Rust crate library identifiers (ompdesk_{core,checks,sysproxy,shell_preview}).",
		pattern: /\bompdesk_(core|checks|sysproxy|shell_preview)\b/g,
		replacement: "momo_$1",
	},
	{
		id: "build-json-manifests",
		step: 2,
		category: "rust-workspace",
		description: "Rename ompdesk*.build.json build manifests to momo*.build.json.",
		pattern: /\bompdesk(-tauri|-shell)?\.build\.json\b/g,
		replacement: "momo$1.build.json",
	},
	{
		id: "builtin-skill-formal",
		step: 4,
		category: "builtin-skills",
		description: "Rename ompdesk-formal-verify skill name and paths to momo-formal-verify.",
		pattern: /\bompdesk-formal-verify\b/g,
		replacement: "momo-formal-verify",
	},
	{
		id: "builtin-skill-mobile",
		step: 4,
		category: "builtin-skills",
		description: "Rename ompdesk-mobile-emulator skill name and paths to momo-mobile-emulator.",
		pattern: /\bompdesk-mobile-emulator\b/g,
		replacement: "momo-mobile-emulator",
	},
	{
		id: "builtin-skill-main",
		step: 4,
		category: "builtin-skills",
		description: "Rename skills/ompdesk path references to skills/momo.",
		pattern: /skills\/ompdesk(?=\/|["'`\s]|$)/g,
		replacement: "skills/momo",
	},
	{
		id: "bridge-role-files",
		step: 4,
		category: "agent-tools",
		description: "Rename ompdesk-role-contracts, ompdesk-roles, bridge-ompdesk-roles-stock, and ompdesk-check.test.",
		pattern: /\b(bridge-)?ompdesk-(role-contracts|roles(?:-stock)?|check\.test)\b/g,
		replacement: "$1momo-$2",
	},

	// --- 6. OS-Standard Fresh Data Paths, Caches, Keychain, Project Hooks & Sockets ---
	{
		id: "macos-user-data",
		step: 3,
		category: "data-paths",
		description: "Rename macOS userData path Application Support/ompdesk -> Application Support/momo.",
		pattern: /Application Support\/ompdesk\b/g,
		replacement: "Application Support/momo",
	},
	{
		id: "windows-appdata",
		step: 3,
		category: "data-paths",
		description: "Rename Windows %APPDATA%\\ompdesk and $APPDATA\\ompdesk paths.",
		pattern: /(%APPDATA%|\$APPDATA)\\ompdesk\b/g,
		replacement: "$1\\momo",
	},
	{
		id: "windows-localappdata-programs",
		step: 3,
		category: "data-paths",
		description: "Rename Windows install root %LOCALAPPDATA%\\Programs\\ompdesk.",
		pattern: /%LOCALAPPDATA%\\Programs\\ompdesk\b/g,
		replacement: "%LOCALAPPDATA%\\Programs\\momo",
	},
	{
		id: "windows-localappdata-updater",
		step: 3,
		category: "data-paths",
		description: "Rename Windows updater pending path %LOCALAPPDATA%\\ompdesk-updater.",
		pattern: /%LOCALAPPDATA%\\ompdesk-updater\b/g,
		replacement: "%LOCALAPPDATA%\\momo-updater",
	},
	{
		id: "windows-localappdata",
		step: 3,
		category: "data-paths",
		description: "Rename Windows managed tools path %LOCALAPPDATA%\\ompdesk.",
		pattern: /%LOCALAPPDATA%\\ompdesk\b/g,
		replacement: "%LOCALAPPDATA%\\momo",
	},
	{
		id: "posix-cache-dir",
		step: 3,
		category: "data-paths",
		description: "Rename POSIX cache path .cache/ompdesk -> .cache/momo.",
		pattern: /\.cache\/ompdesk\b/g,
		replacement: ".cache/momo",
	},
	{
		id: "repo-hooks-dir",
		step: 3,
		category: "data-paths",
		description: "Rename repo-local project hooks dir .ompdesk -> .momo.",
		pattern: /\.ompdesk(?=\/|\\|["'`\s]|$)/g,
		replacement: ".momo",
	},
	{
		id: "macos-keychain",
		step: 3,
		category: "data-paths",
		description: "Rename macOS Keychain service/account names (ompdesk Safe Storage / ompdesk Key).",
		pattern: /\bompdesk (Safe Storage|Key)\b/g,
		replacement: "momo $1",
	},
	{
		id: "dev-updater-setup-diag",
		step: 3,
		category: "data-paths",
		description: "Rename ompdesk-dev, ompdesk-updater, ompdesk-setup, and ompdesk-diagnostics.txt.",
		pattern: /\bompdesk-(dev|updater|setup|diagnostics\.txt)\b/g,
		replacement: "momo-$1",
	},

	// --- 7. Agent Control Tools, XML Message Wrappers, Dotted Keys & MCP IDs ---
	{
		id: "agent-control-tools",
		step: 4,
		category: "agent-tools",
		description: "Rename all 20 ompdesk_* agent control tools to momo_*.",
		pattern:
			/\bompdesk_(session_open|report|sessions|session_send|autopilot|app|schedule|session_stop|session_result|bot|session_answer|session_read|merge|app_list|compare|item|notify|tab_focus|room|checks)\b/g,
		replacement: "momo_$1",
	},
	{
		id: "xml-message-wrappers",
		step: 4,
		category: "agent-tools",
		description: "Rename <ompdesk-*> XML wrappers in lockstep with native/memory ai-memory-hooks.",
		pattern: /(<\/?)ompdesk-(mail|agent-message|worker|bot-note|bot)\b/g,
		replacement: "$1momo-$2",
	},
	{
		id: "dotted-session-keys",
		step: 4,
		category: "agent-tools",
		description: "Rename ompdesk.* dotted session journal and metadata keys to momo.*.",
		pattern:
			/\bompdesk\.(mail|auto-title|checkout-claims|worker|bot|prompt-origin|agent-answer|autopilot[a-z0-9-]*|label|gui-bridge|todo-drift|baseRef)\b/g,
		replacement: "momo.$1",
	},
	{
		id: "mcp-and-bridge-ids",
		step: 4,
		category: "agent-tools",
		description: "Rename MCP server and bridge IDs (ompdesk-memory*, ompdesk-native-input).",
		pattern: /\bompdesk-(memory-recall|memory-curate|memory|native-input)\b/g,
		replacement: "momo-$1",
	},

	// --- 8. UI Strings, Themes & Case-Preserving Product Name Sweep ---
	{
		id: "theme-labels",
		step: 7,
		category: "ui-themes",
		description: "Rename OMPdesk Light / OMPdesk Dark theme labels to Momo Light / Momo Dark.",
		pattern: /\bOMPdesk (Light|Dark)\b/g,
		replacement: "Momo $1",
	},
	{
		id: "theme-locale-keys",
		step: 7,
		category: "ui-themes",
		description: "Rename themePicker.set.ompdesk locale keys to themePicker.set.momo.",
		pattern: /\bthemePicker\.set\.ompdesk\b/g,
		replacement: "themePicker.set.momo",
	},
	{
		id: "product-display-name",
		step: 7,
		category: "product-identity",
		description: "Replace remaining OMPdesk display name with Momo.",
		pattern: /OMPdesk/g,
		replacement: "Momo",
	},
	{
		id: "product-mixed-ompdesk",
		step: 7,
		category: "product-identity",
		description: "Replace mixed-case OMPDesk with Momo.",
		pattern: /OMPDesk/g,
		replacement: "Momo",
	},
	{
		id: "product-title-ompdesk",
		step: 7,
		category: "product-identity",
		description: "Replace title-case Ompdesk (Rust types / headers) with Momo.",
		pattern: /Ompdesk/g,
		replacement: "Momo",
	},
	{
		id: "product-upper-ompdesk",
		step: 7,
		category: "product-identity",
		description: "Replace uppercase OMPDESK with MOMO.",
		pattern: /OMPDESK/g,
		replacement: "MOMO",
	},
	{
		id: "product-lower-ompdesk",
		step: 7,
		category: "product-identity",
		description:
			"Replace remaining lowercase ompdesk identifiers/paths with momo (companion formal-tools is masked).",
		pattern: /ompdesk/g,
		replacement: "momo",
	},
];

/** Post-apply non-text or platform-specific steps required to complete Stage 2 cutover. */
export const MANUAL_FOLLOW_UPS: readonly ManualFollowUp[] = [
	{
		step: 2,
		id: "refresh-cargo-locks",
		title: "Regenerate all 4 Cargo.lock files under native/momo/",
		details:
			"Run `cargo update --workspace --offline` (or `cargo metadata`) in native/momo/, crates/shell/, crates/shell-preview/, and crates/tauri-shell/.",
	},
	{
		step: 3,
		id: "recompute-cli-launcher-hashes",
		title: "Update pinned launcher SHA-256 hashes in cli_install.rs",
		details:
			"Run `cargo test --manifest-path native/momo/Cargo.toml cli_install` and update the pinned SHA-256 test expectations for the new `momo` / `momo.cmd` launcher scripts.",
	},
	{
		step: 6,
		id: "regenerate-brand-icons-macos",
		title: "Redesign WORDMARK_LETTERS and run `bun run gen:icons` on macOS",
		details:
			"Update WORDMARK_LETTERS in scripts/brand-svgs.ts to spell `m o m o`, then run `bun run gen:icons` on macOS (requires iconutil and tiffutil).",
	},
	{
		step: 8,
		id: "signing-workflows-notices",
		title: "Rotate macOS signing cert, update CI bootstrap gates, and regenerate notices",
		details:
			"Create fresh `CN=Momo Code Signing` cert, update scripts/mac-signing.json, set MAC_SIGNING_P12_BASE64 & MAC_SIGNING_PASSWORD on seuput-inc/momo, retarget skills-bump.yml to dev, gate v0.1.0 updater jobs in release.yml, and run `bun scripts/gen-crate-notices.ts && bun run gen:licenses`.",
	},
	{
		step: 9,
		id: "run-full-gates",
		title: "Run all Rust, TypeScript, Biome, Vitest, verify.ts, and media gates",
		details:
			"Run cargo clippy/test across all 4 workspaces + native/memory, `bun run check`, `bun run licenses:check`, `bun scripts/rust-runtime-scope.ts --check-inventory`, `bunx vitest run`, `bun scripts/rebrand-momo/verify.ts`, and `bun run readme:media && bun run readme:check` on macOS.",
	},
];

/** Binary file extensions skipped by both apply.ts and verify.ts. */
export const BINARY_EXTENSIONS: ReadonlySet<string> = new Set([
	".png",
	".jpg",
	".jpeg",
	".gif",
	".webp",
	".ico",
	".icns",
	".tiff",
	".tif",
	".bmp",
	".pdf",
	".zip",
	".gz",
	".tar",
	".7z",
	".jar",
	".p12",
	".pfx",
	".der",
	".woff",
	".woff2",
	".ttf",
	".otf",
	".eot",
	".mp3",
	".mp4",
	".wav",
	".ogg",
	".webm",
	".exe",
	".dll",
	".dylib",
	".so",
	".node",
	".bin",
	".dat",
	".sqlite",
	".db",
]);

/** Directories never traversed when falling back to filesystem walk (outside git). */
export const IGNORED_WALK_DIRS: ReadonlySet<string> = new Set([
	".git",
	"node_modules",
	"target",
	"out",
	"dist",
	".turbo",
]);

/** Convert OS-native relative path to normalized POSIX slashes. */
export function toPosixPath(relPath: string): string {
	return relPath.replaceAll("\\", "/").replace(/^\.\//, "");
}

/** Check whether a POSIX path matches any path prefix (folder or exact file) or RegExp filter. */
export function matchesPathFilter(posixPath: string, filters: readonly (string | RegExp)[]): boolean {
	for (const filter of filters) {
		if (typeof filter === "string") {
			if (filter.endsWith("/")) {
				if (posixPath.startsWith(filter)) return true;
			} else if (posixPath === filter || posixPath.startsWith(`${filter}/`)) {
				return true;
			}
		} else if (filter.test(posixPath)) {
			return true;
		}
	}
	return false;
}

/** Check if a path falls under SKIP_CONTENT_PATHS. */
export function isSkippedContentPath(posixPath: string): boolean {
	return matchesPathFilter(posixPath, SKIP_CONTENT_PATHS);
}

/** Check if a path is an explicitly tracked external stock `omp` adapter path. */
export function isExternalOmpAdapterPath(posixPath: string): boolean {
	return matchesPathFilter(posixPath, EXTERNAL_OMP_ADAPTER_PATHS);
}

/**
 * Check if a file path or its contents should be treated as binary.
 * Inspects the extension first, then checks the first 8 KiB for NUL bytes.
 */
export function isBinaryBuffer(posixPath: string, buffer: Buffer): boolean {
	const dot = posixPath.lastIndexOf(".");
	if (dot >= 0) {
		const ext = posixPath.slice(dot).toLowerCase();
		if (BINARY_EXTENSIONS.has(ext)) return true;
	}
	const sampleLen = Math.min(buffer.length, 8192);
	for (let i = 0; i < sampleLen; i++) {
		if (buffer[i] === 0) return true;
	}
	return false;
}
