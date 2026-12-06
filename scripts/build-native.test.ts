import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { expect, it } from "vitest";
import { checkCompilerInputs, REPO_ROOT, readBuildRecord, sourceSha256, stagedDir } from "./build-native";

it("resolves the staging directory under the checkout cache", () => {
	expect(stagedDir()).toBe(path.join(REPO_ROOT, ".cache", "momo-bin", `${process.platform}-${process.arch}`));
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
			"scripts/worker-budget.ts",
			"resources/gui-bridge/wsl/probe-tools.sh",
			"resources/gui-bridge/modes/bot-section.json",
			"resources/gui-bridge/modes/default-browser-section.json",
			"resources/gui-bridge/turn-scope-policy.json",
			"resources/gui-bridge/worker-contract.json",
			"src/shared/omp-minimum.json",
			"native/momo/crates/shell/src/idle_time.rs",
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
			"scripts/worker-budget.ts",
			"resources/gui-bridge/wsl/probe-tools.sh",
			"resources/gui-bridge/modes/bot-section.json",
			"resources/gui-bridge/modes/default-browser-section.json",
			"resources/gui-bridge/turn-scope-policy.json",
			"resources/gui-bridge/worker-contract.json",
			"src/shared/omp-minimum.json",
			"native/momo/crates/shell/src/idle_time.rs",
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
