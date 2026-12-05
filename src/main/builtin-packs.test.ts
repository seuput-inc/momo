import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import builtinPacks from "../../resources/momo-builtin/builtin-packs.json";
import { BUILTIN_PACKS_MANAGED_DIR, resolveBuiltinPackDir } from "./builtin-packs";

const tempDirs: string[] = [];

function mktemp(prefix: string): string {
	const dir = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
	tempDirs.push(dir);
	return dir;
}

afterEach(() => {
	for (const dir of tempDirs.splice(0)) {
		fs.rmSync(dir, { recursive: true, force: true });
	}
});

describe("builtin-packs registry and active directory resolution", () => {
	it("declares every canonical built-in default skill pack with valid config and manifest files", () => {
		const root = path.resolve(__dirname, "../../resources/momo-builtin");
		const ids = builtinPacks.packs.map(pack => pack.id);
		expect(ids).toEqual(["pstack", "ecc", "ponytail", "interfaces", "matt"]);
		for (const pack of builtinPacks.packs) {
			const configPath = path.join(root, pack.config);
			const manifestPath = path.join(root, pack.manifest);
			expect(fs.existsSync(configPath), pack.config).toBe(true);
			expect(fs.existsSync(manifestPath), pack.manifest).toBe(true);
			const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8")) as {
				version: string;
				commit: string;
				files: Record<string, string>;
			};
			expect(manifest.version.length).toBeGreaterThan(0);
			expect(manifest.commit.length).toBeGreaterThan(0);
			expect(Object.keys(manifest.files).length).toBeGreaterThan(0);
		}
	});

	it("uses a newer managed copy from userData, falls back when bundled is newer, and refuses symlinks", () => {
		const root = mktemp("momo-builtin-packs-");
		const builtinDir = path.join(root, "momo-builtin");
		const userDataDir = path.join(root, "user-data");
		const bundledPack = path.join(builtinDir, "demo");
		const managedPack = path.join(userDataDir, BUILTIN_PACKS_MANAGED_DIR, "demo");

		fs.mkdirSync(bundledPack, { recursive: true });
		fs.writeFileSync(
			path.join(bundledPack, "demo-manifest.json"),
			JSON.stringify({ version: "1.0.0", commit: "aaaaaaa", files: {} }),
		);

		// Without a managed copy, returns bundled.
		expect(resolveBuiltinPackDir(builtinDir, userDataDir, "demo")).toBe(bundledPack);

		// Newer managed version supersedes bundled.
		fs.mkdirSync(managedPack, { recursive: true });
		fs.writeFileSync(
			path.join(managedPack, "demo-manifest.json"),
			JSON.stringify({ version: "1.2.0", commit: "bbbbbbb", files: {} }),
		);
		fs.writeFileSync(path.join(managedPack, ".momo-pack-meta.json"), JSON.stringify({ bundledCommit: "aaaaaaa" }));
		expect(resolveBuiltinPackDir(builtinDir, userDataDir, "demo")).toBe(managedPack);

		// App upgrade with newer bundled version (2.0.0) immediately wins over older managed 1.2.0.
		fs.writeFileSync(
			path.join(bundledPack, "demo-manifest.json"),
			JSON.stringify({ version: "2.0.0", commit: "ccccccc", files: {} }),
		);
		expect(resolveBuiltinPackDir(builtinDir, userDataDir, "demo")).toBe(bundledPack);

		// Same version with newer commit recorded over matching bundledCommit uses managed.
		fs.writeFileSync(
			path.join(managedPack, "demo-manifest.json"),
			JSON.stringify({ version: "2.0.0", commit: "ddddddd", files: {} }),
		);
		fs.writeFileSync(path.join(managedPack, ".momo-pack-meta.json"), JSON.stringify({ bundledCommit: "ccccccc" }));
		expect(resolveBuiltinPackDir(builtinDir, userDataDir, "demo")).toBe(managedPack);

		// Symlinked managed directory is ignored.
		const outside = mktemp("momo-builtin-outside-");
		fs.writeFileSync(
			path.join(outside, "demo-manifest.json"),
			JSON.stringify({ version: "9.9.9", commit: "fffffff", files: {} }),
		);
		fs.rmSync(managedPack, { recursive: true, force: true });
		fs.symlinkSync(outside, managedPack);
		expect(resolveBuiltinPackDir(builtinDir, userDataDir, "demo")).toBe(bundledPack);
	});
});
