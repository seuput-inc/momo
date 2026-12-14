import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import compatibility from "../src/shared/app-compatibility.json";
import {
	bundleIcons,
	checkTauri,
	RECORD_NAME,
	REPO_ROOT,
	releaseEnv,
	sourceFiles,
	sourceSha256,
	type TauriBuildRecord,
	TEST_AUTOMATION,
} from "./build-tauri";

const dirs: string[] = [];

afterEach(() => {
	for (const dir of dirs.splice(0)) fs.rmSync(dir, { recursive: true, force: true });
});

/** A staged folder for this platform whose record fits this checkout's sources and holds exactly the runtime files. */
function stage(patch: Partial<TauriBuildRecord> = {}): string {
	const dir = fs.mkdtempSync(path.join(os.tmpdir(), "tauri-stage-"));
	dirs.push(dir);
	const names = [process.platform === "win32" ? "momo-shell.exe" : "momo-shell"];
	if (process.platform === "darwin") names.push("momo-launcher");
	const files: Record<string, string> = {};
	for (const name of names) {
		fs.writeFileSync(path.join(dir, name), `bytes of ${name}`);
		files[name] = createHash("sha256").update(`bytes of ${name}`).digest("hex");
	}
	const record: TauriBuildRecord = {
		engine: "tauri",
		platform: process.platform,
		arch: process.arch,
		binary: names[0],
		files,
		sourceSha256: sourceSha256(),
		rustc: "rustc 1.95.0",
		features: [],
		...patch,
	};
	fs.writeFileSync(path.join(dir, RECORD_NAME), JSON.stringify(record));
	return dir;
}

describe("the staged Tauri host's features", () => {
	it("accepts a release build with no feature, and a test build only when the test feature is asked for", () => {
		expect(checkTauri(stage()).features).toEqual([]);
		expect(checkTauri(stage({ features: [TEST_AUTOMATION] }), true).features).toEqual([TEST_AUTOMATION]);
	});

	it("refuses a staged host built with the other feature set", () => {
		expect(() => checkTauri(stage({ features: [TEST_AUTOMATION] }))).toThrow(
			/built with features \[test-automation\]/,
		);
		expect(() => checkTauri(stage(), true)).toThrow(/built with features \[\], not \[test-automation\]/);
	});

	it("refuses a record that does not name its features", () => {
		const dir = stage();
		const record = JSON.parse(fs.readFileSync(path.join(dir, RECORD_NAME), "utf8"));
		delete record.features;
		fs.writeFileSync(path.join(dir, RECORD_NAME), JSON.stringify(record));
		expect(() => checkTauri(dir)).toThrow(/unrecorded/);
	});

	it("prints the checkout's source fingerprint via --source-sha256 for CI cache keys", () => {
		const out = spawnSync("bun", [path.join(REPO_ROOT, "scripts/build-tauri.ts"), "--source-sha256"], {
			cwd: REPO_ROOT,
			encoding: "utf8",
		});
		expect(out.status).toBe(0);
		expect(out.stdout.trim()).toBe(sourceSha256());
	});
});

describe("the release host's size", () => {
	it("links the macOS executables to export `_main` alone and hands any other target no linker option", () => {
		expect(releaseEnv("darwin")).toEqual({
			CARGO_PROFILE_RELEASE_STRIP: "none",
			MOMO_BIN_LINK_ARGS: "-Wl,-exported_symbol,_main",
			MACOSX_DEPLOYMENT_TARGET: compatibility.minimumMacOS,
		});
		expect(releaseEnv("win32")).toEqual({});
	});

	it("fingerprints the shared link arguments and every icon tauri.conf.json names", () => {
		expect(bundleIcons()).toEqual([
			"resources/brand/default-window-icon.png",
			"resources/icon.ico",
			"resources/icon.icns",
		]);
		const files = sourceFiles();
		for (const file of [
			"native/momo/crates/tauri-shell/build.rs",
			"native/momo/crates/core/release_link.rs",
			"scripts/mac-strip.ts",
			...bundleIcons(),
		])
			expect(files.has(file), file).toBe(true);
	});

	it("embeds a 64 px default window icon and keeps the full-size executable and bundle icons", () => {
		const read = (file: string) => fs.readFileSync(path.join(REPO_ROOT, file));
		// tauri-codegen decodes the PNG to raw RGBA in the macOS host: 64 × 64 × 4 bytes.
		const png = read("resources/brand/default-window-icon.png");
		expect([png.readUInt32BE(16), png.readUInt32BE(20)]).toEqual([64, 64]);
		// The Windows executable's icon resource (tauri-build) is the whole .ico, 16 to 256 px.
		const ico = read("resources/icon.ico");
		const icoSizes = Array.from({ length: ico.readUInt16LE(4) }, (_, i) => ico.readUInt8(6 + i * 16) || 256);
		expect(icoSizes).toEqual([16, 24, 32, 48, 64, 128, 256]);
		// The Dock's .icns up to 512 pt @2x (`ic10`, 1024 px).
		const icns = read("resources/icon.icns");
		const types: string[] = [];
		for (let at = 8; at < icns.length; at += icns.readUInt32BE(at + 4))
			types.push(icns.toString("latin1", at, at + 4));
		expect(types).toEqual(expect.arrayContaining(["ic07", "ic08", "ic09", "ic10"]));
	});
});
