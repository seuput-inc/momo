import { createHash } from "node:crypto";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { gitSync, initRepo } from "../e2e/fixture/test-repos";
import {
	BINARIES,
	BUILD_MANIFEST,
	binaryFile,
	checkCompilerInputs,
	checkNative,
	fingerprintEnv,
	nativeBuildArgs,
	parseWorktreeList,
	REPO_ROOT,
	readBuildRecord,
	repositoryCheckouts,
	sourceFiles,
	sourceSha256,
	stagedDir,
	stageFromOtherCheckout,
} from "./build-native";

afterEach(() => {
	vi.unstubAllEnvs();
});

it("resolves the staging directory under the checkout cache", () => {
	expect(stagedDir()).toBe(path.join(REPO_ROOT, ".cache", "momo-bin", `${process.platform}-${process.arch}`));
});

it("optimizes only momo-base on Windows and preserves the release profile on the other runners", () => {
	const release = ["build", "--locked", "--release", "--workspace"];
	expect(nativeBuildArgs("win32")).toEqual([...release, "--config", "profile.release.package.momo-base.opt-level=1"]);
	expect(nativeBuildArgs("darwin")).toEqual(release);
	expect(nativeBuildArgs("linux")).toEqual(release);
});

it("reuses the native release build for integration-test and shell changes, not for inputs to either binary", () => {
	const root = fs.mkdtempSync(path.join(os.tmpdir(), "native-build-inputs-"));
	function put(name: string, bytes: string): void {
		const file = path.join(root, name);
		fs.mkdirSync(path.dirname(file), { recursive: true });
		fs.writeFileSync(file, bytes);
	}
	try {
		const inputs = [
			"scripts/build-native.ts",
			"scripts/cargo.ts",
			"scripts/mac-strip.ts",
			"scripts/mac-signing.json",
			"native/memory/momo.json",
			"scripts/worker-budget.ts",
			"resources/gui-bridge/rename-retry.ts",
			"resources/gui-bridge/wsl/probe-tools.sh",
			"resources/gui-bridge/modes/a2ui-catalog.json",
			"resources/gui-bridge/modes/a2ui-schema.json",
			"resources/gui-bridge/modes/bot-section.json",
			"resources/gui-bridge/modes/bot-write-policy.json",
			"resources/gui-bridge/modes/context-compiler.json",
			"resources/gui-bridge/modes/default-browser-section.json",
			"resources/gui-bridge/modes/person-sections.json",
			"resources/gui-bridge/shell-delete-policy.json",
			"resources/gui-bridge/turn-scope-policy.json",
			"resources/gui-bridge/worker-contract.json",
			"src/shared/native-agent-templates.json",
			"src/shared/app-compatibility.json",
			"src/shared/omp-minimum.json",
			"src/shared/ipc-error-codes.ts",
			"src/shared/ipc-types.ts",
			"native/momo/crates/shell/src/idle_time.rs",
			"native/momo/crates/tauri-shell/src/native_labels.json",
			"resources/momo-builtin/skills/momo/references/cli.md",
			".cargo/config.toml",
			"native/momo/Cargo.toml",
			"native/momo/Cargo.lock",
			"native/momo/rust-toolchain.toml",
			"native/momo/crates/core/src/main.rs",
			"native/momo/crates/cli/Cargo.toml",
			"native/momo/crates/checks/src/reporters/playwright.cjs",
			"native/momo/crates/new-member/build.rs",
		];
		for (const name of inputs) put(name, "before");
		const before = sourceSha256(root);
		for (const name of [
			"cli/tests/admission.rs",
			"tauri-shell/src/watchdog.rs",
			"shell/src/lib.rs",
			"shell-preview/Cargo.toml",
		]) {
			put(`native/momo/crates/${name}`, "not linked");
		}
		expect(sourceSha256(root)).toBe(before);
		for (const name of inputs) {
			put(name, "after");
			expect(sourceSha256(root), name).not.toBe(before);
			put(name, "before");
		}
	} finally {
		fs.rmSync(root, { recursive: true, force: true });
	}
});

it("keys the build on the runner's OS image, not on which weekly build of it the runner got", () => {
	vi.stubEnv("ImageOS", "macos15");
	vi.stubEnv("ImageVersion", "20261201.0001");
	const before = sourceSha256();
	vi.stubEnv("ImageVersion", "20261208.0042");
	expect(sourceSha256()).toBe(before);
	vi.stubEnv("ImageVersion", undefined);
	expect(sourceSha256()).toBe(before);
	vi.stubEnv("ImageOS", "macos26");
	expect(sourceSha256()).not.toBe(before);
	vi.stubEnv("ImageOS", "macos15");
	vi.stubEnv("MACOSX_DEPLOYMENT_TARGET", "99.0");
	expect(sourceSha256()).not.toBe(before);
});

it("keys the build on the release recipe, not on a session's build budget", () => {
	const budget = ["CARGO_BUILD_JOBS", "CARGO_PROFILE_DEV_CODEGEN_UNITS", "CARGO_PROFILE_TEST_CODEGEN_UNITS"];
	for (const key of budget) vi.stubEnv(key, undefined);
	const before = sourceSha256();
	for (const key of budget) vi.stubEnv(key, "3");
	expect(sourceSha256()).toBe(before);
	vi.stubEnv("CARGO_PROFILE_RELEASE_OPT_LEVEL", "0");
	expect(sourceSha256()).not.toBe(before);
	vi.stubEnv("CARGO_PROFILE_RELEASE_OPT_LEVEL", undefined);
	vi.stubEnv("CARGO_BUILD_RUSTFLAGS", "-Ctarget-cpu=native");
	expect(sourceSha256()).not.toBe(before);
});

it("hashes a CI runner's variables as before: only a session's build budget is left out", () => {
	// The variables the fingerprint hashed before the budget was left out.
	const previous = (key: string) =>
		/^CARGO_(BUILD_|PROFILE_|TARGET_|ENCODED_RUSTFLAGS$)/.test(key) ||
		/^(RUSTFLAGS|RUSTC|RUSTC_WRAPPER|RUSTC_WORKSPACE_WRAPPER|RUSTUP_TOOLCHAIN|SDKROOT|MACOSX_DEPLOYMENT_TARGET|CC|CFLAGS|LDFLAGS|ImageOS)$/.test(
			key,
		);
	const runner: Record<string, string> = {
		ImageOS: "macos15",
		ImageVersion: "20261208.0042",
		GITHUB_ACTIONS: "true",
		RUNNER_ENVIRONMENT: "github-hosted",
		CARGO_HOME: "/Users/runner/.cargo",
		CARGO_INCREMENTAL: "0",
		CARGO_TERM_COLOR: "always",
		CARGO_TARGET_DIR: "/Users/runner/work/target",
		CARGO_BUILD_RUSTFLAGS: "-Dwarnings",
		CARGO_PROFILE_RELEASE_STRIP: "none",
		RUSTUP_TOOLCHAIN: "1.100.0",
		MACOSX_DEPLOYMENT_TARGET: "12.0",
		PATH: "/usr/bin",
	};
	const hashed = Object.entries(runner)
		.filter(([key]) => previous(key))
		.sort(([a], [b]) => (a < b ? -1 : 1));
	expect(fingerprintEnv(runner, "darwin")).toEqual(hashed);
	const session = {
		...runner,
		CARGO_BUILD_JOBS: "1",
		CARGO_PROFILE_DEV_CODEGEN_UNITS: "1",
		CARGO_PROFILE_TEST_CODEGEN_UNITS: "1",
		CARGO_PROFILE_DEV_DEBUG: "0",
	};
	expect(fingerprintEnv(session, "darwin")).toEqual(hashed);
	// Windows matches a name in any case and hashes it upper-cased (Git Bash hands them on so).
	expect(
		fingerprintEnv({ cargo_build_jobs: "2", Cargo_Profile_Release_Lto: "fat", ImageOS: "win25" }, "win32"),
	).toEqual([
		["CARGO_PROFILE_RELEASE_LTO", "fat"],
		["IMAGEOS", "win25"],
	]);
});

it("refuses a link in the built-in skills, which would embed a file from elsewhere", () => {
	const root = fs.mkdtempSync(path.join(os.tmpdir(), "native-build-skills-"));
	const outside = fs.mkdtempSync(path.join(os.tmpdir(), "native-build-outside-"));
	try {
		const skills = path.join(root, "resources/momo-builtin/skills");
		fs.mkdirSync(path.join(skills, "momo"), { recursive: true });
		fs.mkdirSync(path.join(root, "native/momo"), { recursive: true });
		for (const name of [
			"scripts/build-native.ts",
			"scripts/cargo.ts",
			"scripts/mac-strip.ts",
			"scripts/mac-signing.json",
			"native/memory/momo.json",
			"scripts/worker-budget.ts",
			"resources/gui-bridge/rename-retry.ts",
			"resources/gui-bridge/wsl/probe-tools.sh",
			"resources/gui-bridge/modes/a2ui-catalog.json",
			"resources/gui-bridge/modes/a2ui-schema.json",
			"resources/gui-bridge/modes/bot-section.json",
			"resources/gui-bridge/modes/bot-write-policy.json",
			"resources/gui-bridge/modes/context-compiler.json",
			"resources/gui-bridge/modes/default-browser-section.json",
			"resources/gui-bridge/modes/person-sections.json",
			"resources/gui-bridge/shell-delete-policy.json",
			"resources/gui-bridge/turn-scope-policy.json",
			"resources/gui-bridge/worker-contract.json",
			"src/shared/native-agent-templates.json",
			"src/shared/app-compatibility.json",
			"src/shared/omp-minimum.json",
			"src/shared/ipc-error-codes.ts",
			"src/shared/ipc-types.ts",
			"native/momo/crates/shell/src/idle_time.rs",
			"native/momo/crates/tauri-shell/src/native_labels.json",
		]) {
			fs.mkdirSync(path.dirname(path.join(root, name)), { recursive: true });
			fs.writeFileSync(path.join(root, name), "");
		}
		fs.writeFileSync(path.join(skills, "momo/SKILL.md"), "real");
		fs.writeFileSync(path.join(outside, "SKILL.md"), "secret");
		expect(() => sourceSha256(root)).not.toThrow();
		// A folder link (a junction on Windows, which needs no privilege) inside the skills.
		fs.symlinkSync(outside, path.join(skills, "elsewhere"), "junction");
		expect(() => sourceSha256(root)).toThrow(/skills\/elsewhere is a symbolic link/);
		fs.unlinkSync(path.join(skills, "elsewhere"));
		// The skills folder itself, or a folder above it, linked out of the checkout.
		const real = path.join(root, "resources/momo-builtin/real-skills");
		fs.renameSync(skills, real);
		fs.mkdirSync(path.join(outside, "momo"), { recursive: true });
		fs.writeFileSync(path.join(outside, "momo/SKILL.md"), "secret");
		fs.symlinkSync(outside, skills, "junction");
		expect(() => sourceSha256(root)).toThrow(/momo-builtin\/skills is a symbolic link/);
		fs.unlinkSync(skills);
		const builtin = path.join(root, "resources/momo-builtin");
		fs.renameSync(builtin, path.join(root, "resources/real-builtin"));
		fs.mkdirSync(path.join(outside, "skills"), { recursive: true });
		fs.symlinkSync(outside, builtin, "junction");
		expect(() => sourceSha256(root)).toThrow(/resources\/momo-builtin is a symbolic link/);
		fs.unlinkSync(builtin);
		fs.renameSync(path.join(root, "resources/real-builtin"), builtin);
		fs.renameSync(real, skills);
		expect(() => sourceSha256(root)).not.toThrow();
		// A SKILL.md that links to a file elsewhere.
		fs.rmSync(path.join(skills, "momo/SKILL.md"));
		try {
			fs.symlinkSync(path.join(outside, "SKILL.md"), path.join(skills, "momo/SKILL.md"), "file");
		} catch {
			return; // Windows without the right to make file links: build.rs's own test and other platforms cover it.
		}
		expect(() => sourceSha256(root)).toThrow(/momo\/SKILL.md is a symbolic link/);
	} finally {
		fs.rmSync(root, { recursive: true, force: true });
		fs.rmSync(outside, { recursive: true, force: true });
	}
});

it("refuses to stage either binary if Cargo reports a source outside the fingerprint", () => {
	const root = fs.mkdtempSync(path.join(os.tmpdir(), "native-dep-info-"));
	const workspace = path.join(root, "native/momo");
	const target = path.join(workspace, "target/release");
	try {
		fs.mkdirSync(target, { recursive: true });
		fs.mkdirSync(path.join(workspace, "crates/shared/src"), { recursive: true });
		const skills = path.join(root, "resources/momo-builtin/skills");
		fs.mkdirSync(path.join(skills, "momo"), { recursive: true });
		fs.writeFileSync(path.join(skills, "momo/SKILL.md"), "skill");
		fs.mkdirSync(path.join(workspace, "crates/cli/tests"), { recursive: true });
		fs.writeFileSync(path.join(workspace, "crates/shared/src/build input.txt"), "shared input");
		// The CLI's build script watches the skills folder itself (absolute: it is outside the workspace).
		// Its generated file (`OUT_DIR`) is derived from those inputs.
		const deps = `target/release/bin: crates/shared/src/build\\ input.txt ${skills.replaceAll(" ", "\\ ")} target/release/build/momo-cli/ce64eb8c/out/skills.rs\n`;
		for (const bin of ["momo", "momo-core"]) fs.writeFileSync(path.join(target, `${bin}.d`), deps);
		expect(() => checkCompilerInputs(root)).not.toThrow();
		for (const bin of ["momo", "momo-core"]) {
			const file = path.join(target, `${bin}.d`);
			fs.writeFileSync(file, "target/release/bin: crates/cli/tests/admission.rs\n");
			expect(() => checkCompilerInputs(root)).toThrow(`${bin} compiled native/momo/crates/cli/tests/admission.rs`);
			// A folder counts only when the fingerprint walks it.
			fs.writeFileSync(file, "target/release/bin: crates/cli/tests\n");
			expect(() => checkCompilerInputs(root)).toThrow(`${bin} compiled native/momo/crates/cli/tests`);
			fs.writeFileSync(file, deps);
		}
	} finally {
		fs.rmSync(root, { recursive: true, force: true });
	}
});

it("treats an interrupted legacy build record as a cache miss", () => {
	const root = fs.mkdtempSync(path.join(os.tmpdir(), "native-build-record-"));
	try {
		const manifest = path.join(root, "momo.build.json");
		fs.writeFileSync(manifest, "{");
		expect(readBuildRecord(manifest)).toBeNull();
	} finally {
		fs.rmSync(root, { recursive: true, force: true });
	}
});

interface RustIncludeRef {
	file: string;
	line: number;
	macro: "include_str!" | "include_bytes!";
	raw: string;
	resolved: string;
}

function isIdentStart(ch: string | undefined): boolean {
	return ch !== undefined && ((ch >= "a" && ch <= "z") || (ch >= "A" && ch <= "Z") || ch === "_");
}

function isIdentContinue(ch: string | undefined): boolean {
	return isIdentStart(ch) || (ch !== undefined && ch >= "0" && ch <= "9");
}

function skipWhitespaceAndComments(src: string, pos: number): number {
	while (pos < src.length) {
		const ch = src[pos];
		if (ch === " " || ch === "\t" || ch === "\r" || ch === "\n") {
			pos++;
			continue;
		}
		if (ch === "/" && src[pos + 1] === "/") {
			const nl = src.indexOf("\n", pos + 2);
			pos = nl < 0 ? src.length : nl + 1;
			continue;
		}
		if (ch === "/" && src[pos + 1] === "*") {
			let depth = 1;
			pos += 2;
			while (pos < src.length && depth > 0) {
				if (src[pos] === "/" && src[pos + 1] === "*") {
					depth++;
					pos += 2;
				} else if (src[pos] === "*" && src[pos + 1] === "/") {
					depth--;
					pos += 2;
				} else {
					pos++;
				}
			}
			continue;
		}
		break;
	}
	return pos;
}

function readRawStringLiteral(src: string, pos: number): { value: string; end: number } | null {
	let p = pos;
	if (src[p] === "b" || src[p] === "c") p++;
	if (src[p] !== "r") return null;
	p++;
	let hashes = 0;
	while (src[p] === "#") {
		hashes++;
		p++;
	}
	if (src[p] !== '"') return null;
	const start = p + 1;
	const closing = `"${"#".repeat(hashes)}`;
	const endQuote = src.indexOf(closing, start);
	if (endQuote < 0) return { value: src.slice(start), end: src.length };
	return { value: src.slice(start, endQuote), end: endQuote + closing.length };
}

function readNormalStringLiteral(src: string, pos: number): { value: string; end: number } | null {
	let p = pos;
	if (src[p] === "b" || src[p] === "c") p++;
	if (src[p] !== '"') return null;
	p++;
	let value = "";
	while (p < src.length) {
		const ch = src[p];
		if (ch === "\\") {
			const next = src[p + 1];
			if (next === undefined) return { value, end: src.length };
			if (next === "n") value += "\n";
			else if (next === "r") value += "\r";
			else if (next === "t") value += "\t";
			else value += next;
			p += 2;
			continue;
		}
		if (ch === '"') return { value, end: p + 1 };
		value += ch;
		p++;
	}
	return { value, end: src.length };
}

function skipRustToken(src: string, pos: number): number {
	const skipped = skipWhitespaceAndComments(src, pos);
	if (skipped > pos) return skipped;
	const raw = readRawStringLiteral(src, pos);
	if (raw) return raw.end;
	const str = readNormalStringLiteral(src, pos);
	if (str) return str.end;
	// Char literals (avoid treating lifetimes like `'a` or `'static` as char literals).
	if (src[pos] === "'") {
		if (src[pos + 1] === "\\") {
			let p = pos + 2;
			while (p < src.length && src[p] !== "'" && src[p] !== "\n") p++;
			if (src[p] === "'") return p + 1;
		} else if (pos + 2 < src.length && src[pos + 1] !== "\n" && src[pos + 2] === "'") {
			return pos + 3;
		}
	}
	if (isIdentStart(src[pos])) {
		let p = pos + 1;
		while (isIdentContinue(src[p])) p++;
		return p;
	}
	return pos + 1;
}

function matchAttr(src: string, pos: number): { inner: boolean; body: string; end: number } | null {
	if (src[pos] !== "#") return null;
	let p = pos + 1;
	const inner = src[p] === "!";
	if (inner) p++;
	p = skipWhitespaceAndComments(src, p);
	if (src[p] !== "[") return null;
	const bodyStart = p + 1;
	let depth = 1;
	p++;
	while (p < src.length && depth > 0) {
		const next = skipRustToken(src, p);
		if (next === p + 1) {
			if (src[p] === "[") depth++;
			else if (src[p] === "]") depth--;
		}
		p = next;
	}
	return { inner, body: src.slice(bodyStart, p - 1), end: p };
}

function isCfgTestAttrBody(body: string): boolean {
	return body.replaceAll(/\s+/g, "") === "cfg(test)";
}

function skipAnnotatedItem(src: string, pos: number): number {
	let p = skipWhitespaceAndComments(src, pos);
	while (p < src.length) {
		const attr = matchAttr(src, p);
		if (!attr || attr.inner) break;
		p = skipWhitespaceAndComments(src, attr.end);
	}
	let braceDepth = 0;
	let parenDepth = 0;
	let bracketDepth = 0;
	while (p < src.length) {
		const next = skipRustToken(src, p);
		if (next === p + 1) {
			const ch = src[p];
			if (ch === "(") parenDepth++;
			else if (ch === ")" && parenDepth > 0) parenDepth--;
			else if (ch === "[") bracketDepth++;
			else if (ch === "]" && bracketDepth > 0) bracketDepth--;
			else if (ch === "{") braceDepth++;
			else if (ch === "}") {
				if (braceDepth > 0) braceDepth--;
				if (braceDepth === 0 && parenDepth === 0 && bracketDepth === 0) return next;
			} else if (ch === ";" && braceDepth === 0 && parenDepth === 0 && bracketDepth === 0) {
				return next;
			}
		}
		p = next;
	}
	return p;
}

function extractRustIncludes(file: string, src: string, root: string): RustIncludeRef[] {
	const refs: RustIncludeRef[] = [];
	const closers: Record<string, string> = { "(": ")", "[": "]", "{": "}" };
	let pos = 0;
	while (pos < src.length) {
		pos = skipWhitespaceAndComments(src, pos);
		if (pos >= src.length) break;
		const attr = matchAttr(src, pos);
		if (attr) {
			if (isCfgTestAttrBody(attr.body)) {
				if (attr.inner) return [];
				pos = skipAnnotatedItem(src, attr.end);
			} else {
				pos = attr.end;
			}
			continue;
		}
		if (isIdentStart(src[pos])) {
			const start = pos;
			let p = pos + 1;
			while (isIdentContinue(src[p])) p++;
			const ident = src.slice(start, p);
			if (ident === "include_str" || ident === "include_bytes") {
				let cur = skipWhitespaceAndComments(src, p);
				if (src[cur] === "!") {
					cur = skipWhitespaceAndComments(src, cur + 1);
					const close = closers[src[cur]];
					if (close) {
						cur = skipWhitespaceAndComments(src, cur + 1);
						const lit =
							src[cur] === '"'
								? readNormalStringLiteral(src, cur)
								: src[cur] === "r"
									? readRawStringLiteral(src, cur)
									: null;
						if (lit) {
							let after = skipWhitespaceAndComments(src, lit.end);
							if (src[after] === ",") after = skipWhitespaceAndComments(src, after + 1);
							if (src[after] === close) {
								const line = src.slice(0, start).split("\n").length;
								const resolved = path
									.relative(root, path.resolve(path.dirname(path.join(root, file)), lit.value))
									.split(path.sep)
									.join("/");
								refs.push({
									file,
									line,
									macro: `${ident}!`,
									raw: lit.value,
									resolved,
								});
								pos = after + 1;
								continue;
							}
						}
					}
				}
			}
		}
		pos = skipRustToken(src, pos);
	}
	return refs;
}

function isTestOnlyRustFile(file: string): boolean {
	if (file.includes("/tests/")) return true;
	const base = path.posix.basename(file);
	return base === "tests.rs" || base === "test_support.rs" || /_tests?\.rs$/.test(base);
}

it("fingerprints every file outside native/momo referenced by include_str! or include_bytes! in workspace Rust sources", () => {
	const fingerprinted = new Set(sourceFiles(REPO_ROOT));
	const rustFiles = [...fingerprinted].filter(
		file => file.startsWith("native/momo/") && file.endsWith(".rs") && !isTestOnlyRustFile(file),
	);
	const externalRefs: RustIncludeRef[] = [];
	const missing: RustIncludeRef[] = [];
	for (const file of rustFiles) {
		const src = fs.readFileSync(path.join(REPO_ROOT, file), "utf8");
		for (const ref of extractRustIncludes(file, src, REPO_ROOT)) {
			if (!ref.resolved.startsWith("native/momo/")) externalRefs.push(ref);
			if (!fingerprinted.has(ref.resolved)) missing.push(ref);
		}
	}
	expect(externalRefs.length).toBeGreaterThan(0);
	const detail = missing
		.map(
			ref =>
				`${ref.file}:${ref.line} references ${ref.resolved} via ${ref.macro}("${ref.raw}"), which is missing from scripts/build-native.ts sourceFiles`,
		)
		.join("\n");
	expect(missing, detail).toEqual([]);
});

it("extracts release include_str!/include_bytes! paths while ignoring comments, strings, and #[cfg(test)] blocks", () => {
	const src = `
// include_str!("../../../../../../resources/ignored-line-comment.json")
/* include_bytes!("../../../../../../resources/ignored-block-comment.bin") */
const DOC: &str = r#"include_str!("../../../../../../resources/ignored-string.json")"#;
const A: &str = include_str!(
	"../../../../../../resources/a.json",
);
const B: &[u8] = include_bytes!(r#"../../../../../../src/shared/b.bin"#);

#[cfg(test)]
#[allow(dead_code)]
mod tests {
	const C: &str = include_str!("../../../../../../resources/test-only.json");
	fn brace_in_string() { let _ = "}"; let _ = '}'; }
}

#[cfg(test)]
const D: &str = include_bytes!("../../../../../../resources/test-only-const.bin");
`;
	const refs = extractRustIncludes("native/momo/crates/core/src/mod/file.rs", src, REPO_ROOT);
	expect(refs.map(r => [r.macro, r.resolved])).toEqual([
		["include_str!", "resources/a.json"],
		["include_bytes!", "src/shared/b.bin"],
	]);
});

describe("another checkout's release build of the same sources", () => {
	const key = `${process.platform}-${process.arch}`;
	const source = sourceSha256();
	let root = "";
	afterEach(() => {
		if (root) fs.rmSync(root, { recursive: true, force: true });
	});

	/** This checkout (`self`) and where its build is staged (`target`), in a fresh folder of sibling checkouts. */
	function setup() {
		root = fs.mkdtempSync(path.join(os.tmpdir(), "native-sibling-"));
		const self = path.join(root, "self");
		fs.mkdirSync(self);
		return { self, target: path.join(self, ".cache/momo-bin", key) };
	}
	/** A checkout staging a release build of `from` whose binaries hold `bytes`; its record names `record`'s hashes. */
	function checkout(name: string, options: { from?: string; bytes?: string; record?: string } = {}): string {
		const dir = path.join(root, name);
		const staged = path.join(dir, ".cache/momo-bin", key);
		fs.mkdirSync(staged, { recursive: true });
		const bytes = options.bytes ?? `${name} build`;
		const binaries: Record<string, string> = {};
		for (const bin of BINARIES) {
			fs.writeFileSync(path.join(staged, binaryFile(bin)), `${bytes} ${bin}`);
			binaries[binaryFile(bin)] = createHash("sha256")
				.update(`${options.record ?? bytes} ${bin}`)
				.digest("hex");
		}
		const record = {
			binaries,
			sourceSha256: options.from ?? source,
			platform: process.platform,
			arch: process.arch,
			rustc: "rustc 1.100.0",
			builtAt: "2026-12-14T00:00:00.000Z",
			buildSeconds: 268,
		};
		fs.writeFileSync(path.join(staged, BUILD_MANIFEST), JSON.stringify(record));
		return dir;
	}
	const staged = (dir: string, file = "") => path.join(dir, ".cache/momo-bin", key, file);
	const read = (file: string) => fs.readFileSync(file, "utf8");
	const leftovers = (target: string) =>
		fs.existsSync(target) ? fs.readdirSync(target).filter(name => /\.(from|tmp)-/.test(name)) : [];

	it("stages a sibling's verified binaries and record, which then pass this checkout's own check", () => {
		const { self, target } = setup();
		const sibling = checkout("sibling");
		expect(stageFromOtherCheckout([sibling], target, source, self)).toBe(sibling);
		expect(checkNative(target)).toEqual(readBuildRecord(staged(sibling, BUILD_MANIFEST)));
		for (const bin of BINARIES) expect(read(path.join(target, binaryFile(bin)))).toBe(`sibling build ${bin}`);
		expect(leftovers(target)).toEqual([]);
	});

	it("never takes this checkout's own folder, other sources or another platform's build", () => {
		const { self, target } = setup();
		// A complete build of these sources in this very checkout, as git also lists it: never a source.
		fs.cpSync(path.join(checkout("twin"), ".cache"), path.join(self, ".cache"), { recursive: true });
		const older = checkout("older", { from: "0".repeat(64) });
		const other = checkout("other");
		fs.writeFileSync(
			staged(other, BUILD_MANIFEST),
			JSON.stringify({ ...readBuildRecord(staged(other, BUILD_MANIFEST)), arch: "ppc" }),
		);
		expect(stageFromOtherCheckout([self, older, other], target, source, self)).toBeUndefined();
		for (const bin of BINARIES) expect(read(path.join(target, binaryFile(bin)))).toBe(`twin build ${bin}`);
	});

	it("drops a build whose bytes differ from its record, or that misses a binary, and leaves this one's untouched", () => {
		const { self, target } = setup();
		fs.mkdirSync(target, { recursive: true });
		fs.writeFileSync(path.join(target, BUILD_MANIFEST), "{}");
		for (const bin of BINARIES) fs.writeFileSync(path.join(target, binaryFile(bin)), "mine");
		const tampered = checkout("tampered", { record: "what was built" });
		const partial = checkout("partial");
		fs.rmSync(staged(partial, binaryFile(BINARIES[BINARIES.length - 1])));
		expect(stageFromOtherCheckout([tampered, partial], target, source, self)).toBeUndefined();
		expect(read(path.join(target, BUILD_MANIFEST))).toBe("{}");
		for (const bin of BINARIES) expect(read(path.join(target, binaryFile(bin)))).toBe("mine");
		expect(leftovers(target)).toEqual([]);
		// The next checkout in the list still counts.
		const good = checkout("good");
		expect(stageFromOtherCheckout([tampered, partial, good], target, source, self)).toBe(good);
		expect(() => checkNative(target)).not.toThrow();
		expect(leftovers(target)).toEqual([]);
	});

	it("reads nothing through a link, or from a path git did not give as absolute", () => {
		const { self, target } = setup();
		const outside = checkout("outside");
		// A folder link (a junction on Windows, which needs no privilege) at each level from the checkout down.
		const linkedCheckout = path.join(root, "linked-checkout");
		fs.symlinkSync(outside, linkedCheckout, "junction");
		const linkedCache = path.join(root, "linked-cache");
		fs.mkdirSync(linkedCache);
		fs.symlinkSync(path.join(outside, ".cache"), path.join(linkedCache, ".cache"), "junction");
		const linkedStage = path.join(root, "linked-stage");
		fs.mkdirSync(path.join(linkedStage, ".cache/momo-bin"), { recursive: true });
		fs.symlinkSync(staged(outside), staged(linkedStage), "junction");
		const candidates = [linkedCheckout, linkedCache, linkedStage, path.relative(process.cwd(), outside)];
		// A binary or the record linked to the same file elsewhere (file links need Developer Mode on Windows).
		if (process.platform !== "win32") {
			for (const [name, file] of [
				["linked-binary", binaryFile("momo-core")],
				["linked-record", BUILD_MANIFEST],
			]) {
				const dir = path.join(root, name);
				fs.mkdirSync(path.dirname(staged(dir)), { recursive: true });
				fs.cpSync(staged(outside), staged(dir), { recursive: true });
				fs.rmSync(staged(dir, file));
				fs.symlinkSync(staged(outside, file), staged(dir, file));
				candidates.push(dir);
			}
		}
		expect(stageFromOtherCheckout(candidates, target, source, self)).toBeUndefined();
		expect(fs.existsSync(target)).toBe(false);
		// The same build, read from its own real folder, is accepted.
		expect(stageFromOtherCheckout([outside], target, source, self)).toBe(outside);
	});

	it("lists the main checkout and its linked worktrees from git, not bare or prunable ones", async () => {
		const porcelain = `${[
			"worktree /repo",
			"HEAD 1111",
			"branch refs/heads/dev",
			"",
			"worktree /repo.git",
			"bare",
			"",
			"worktree /work/one",
			"HEAD 2222",
			"detached",
			"locked",
			"",
			"worktree /work/gone",
			"HEAD 3333",
			"branch refs/heads/gone",
			"prunable gitdir file points to non-existent location",
			"",
		].join("\0")}\0`;
		expect(parseWorktreeList(porcelain)).toEqual(["/repo", "/work/one"]);

		setup();
		const main = path.join(root, "main");
		await initRepo(main);
		const linked = path.join(root, "linked");
		gitSync(main, "worktree", "add", "-q", "--detach", linked);
		const real = (dir: string) => fs.realpathSync(dir);
		expect(repositoryCheckouts(linked).map(real)).toEqual([real(main), real(linked)]);
	});
});
