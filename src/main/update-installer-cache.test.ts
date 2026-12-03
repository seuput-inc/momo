import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { NSIS_SELF_COPY, pruneInstallerCache } from "./update-installer-cache";

const SETUP = "pending/momo-windows-setup.exe";
const roots: string[] = [];

/** A `momo-updater` folder holding `files` (path → contents). */
function cacheWith(files: Record<string, string>): string {
	const root = fs.mkdtempSync(path.join(os.tmpdir(), "momo-updater-"));
	roots.push(root);
	for (const [name, text] of Object.entries(files)) {
		const file = path.join(root, name);
		fs.mkdirSync(path.dirname(file), { recursive: true });
		fs.writeFileSync(file, text);
	}
	return root;
}

/** What is left, as sorted `/` paths. */
function left(root: string): string[] {
	return (fs.readdirSync(root, { recursive: true }) as string[])
		.filter(name => fs.statSync(path.join(root, name)).isFile())
		.map(name => name.split(path.sep).join("/"))
		.sort();
}

afterEach(() => {
	for (const root of roots.splice(0)) fs.rmSync(root, { recursive: true, force: true });
});

describe("pruneInstallerCache", () => {
	it("removes the setup that installed this version, the NSIS copy and what an older updater left", async () => {
		const root = cacheWith({
			[NSIS_SELF_COPY]: "12345",
			[SETUP]: "123",
			[`${SETUP}.version`]: "0.7.1",
			"pending/update-info.json": "{}",
			"pending/momo-0.6.0-setup.exe": "1",
		});
		const pruned = await pruneInstallerCache(root, "0.7.1");
		expect(left(root)).toEqual([]);
		expect(pruned.removed).toHaveLength(5);
		expect(pruned.bytes).toBe(5 + 3 + 5 + 2 + 1);
		expect(pruned.failed).toEqual([]);
	});

	it("removes a setup an older version downloaded and a newer one superseded", async () => {
		const root = cacheWith({ [SETUP]: "x", [`${SETUP}.version`]: "0.7.0", [`${SETUP}.partial`]: "x" });
		await pruneInstallerCache(root, "0.7.1");
		expect(left(root)).toEqual([]);
	});

	it("keeps an update still to install, with its marker and its partial download", async () => {
		const root = cacheWith({
			[NSIS_SELF_COPY]: "x",
			[SETUP]: "x",
			[`${SETUP}.version`]: "0.8.0\n",
			[`${SETUP}.partial`]: "x",
		});
		await pruneInstallerCache(root, "0.7.1");
		expect(left(root)).toEqual([SETUP, `${SETUP}.partial`, `${SETUP}.version`]);
	});

	it("keeps a setup whose version nobody wrote down", async () => {
		const root = cacheWith({ [NSIS_SELF_COPY]: "x", [SETUP]: "x" });
		await pruneInstallerCache(root, "0.7.1");
		expect(left(root)).toEqual([SETUP]);
	});

	it("leaves folders alone and answers nothing for a cache that is not there", async () => {
		const root = cacheWith({ "pending/nested/file.bin": "x" });
		await pruneInstallerCache(root, "0.7.1");
		expect(left(root)).toEqual(["pending/nested/file.bin"]);
		expect(await pruneInstallerCache(path.join(root, "missing"), "0.7.1")).toEqual({
			removed: [],
			bytes: 0,
			failed: [],
		});
	});
});
