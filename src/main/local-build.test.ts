import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { copyPickedBuild, LocalBuildPathError, readSetupFacts, removeStagedFolder } from "./local-build";

let dir: string;

beforeEach(() => {
	dir = fs.mkdtempSync(path.join(os.tmpdir(), "momo-local-build-"));
});
afterEach(() => fs.rmSync(dir, { recursive: true, force: true }));

describe("copyPickedBuild", () => {
	it("copies a plain file whole into a destination that did not exist", async () => {
		const source = path.join(dir, "momo.dmg");
		fs.writeFileSync(source, Buffer.alloc(300_000, 7));
		const destination = path.join(dir, "updates", "momo-0.0.0-local.dmg");
		await copyPickedBuild(source, destination);
		expect(fs.readFileSync(destination).equals(fs.readFileSync(source))).toBe(true);
		// Never over a file that is already there.
		await expect(copyPickedBuild(source, destination)).rejects.toThrow();
	});

	it.runIf(process.platform !== "win32")("refuses a link, a folder and an empty file, leaving nothing", async () => {
		const target = path.join(dir, "real.dmg");
		fs.writeFileSync(target, "image");
		const link = path.join(dir, "link.dmg");
		fs.symlinkSync(target, link);
		const folder = path.join(dir, "folder.dmg");
		fs.mkdirSync(folder);
		const empty = path.join(dir, "empty.dmg");
		fs.writeFileSync(empty, "");
		const destination = path.join(dir, "updates", "copy.dmg");
		for (const picked of [link, folder, empty, path.join(dir, "missing.dmg")]) {
			await expect(copyPickedBuild(picked, destination), picked).rejects.toBeInstanceOf(LocalBuildPathError);
			expect(fs.existsSync(destination)).toBe(false);
		}
	});
});

describe("removeStagedFolder", () => {
	it("removes a staged version folder directly under updates and nothing else", async () => {
		const updates = path.join(dir, "updates");
		const app = path.join(updates, "9.9.9", "Momo.app");
		fs.mkdirSync(path.join(app, "Contents"), { recursive: true });
		const outside = path.join(dir, "elsewhere", "Momo.app");
		fs.mkdirSync(outside, { recursive: true });
		await removeStagedFolder(updates, outside);
		expect(fs.existsSync(outside)).toBe(true);
		await removeStagedFolder(updates, app);
		expect(fs.existsSync(path.join(updates, "9.9.9"))).toBe(false);
	});

	it.runIf(process.platform !== "win32")("never follows a version folder that is a link", async () => {
		const updates = path.join(dir, "updates");
		fs.mkdirSync(updates);
		const keep = path.join(dir, "keep");
		fs.mkdirSync(path.join(keep, "Momo.app"), { recursive: true });
		fs.symlinkSync(keep, path.join(updates, "9.9.9"));
		await removeStagedFolder(updates, path.join(updates, "9.9.9", "Momo.app"));
		expect(fs.existsSync(path.join(keep, "Momo.app"))).toBe(true);
	});
});

describe("readSetupFacts", () => {
	it("reads nothing from a file that is no setup", async () => {
		const file = path.join(dir, "setup.exe");
		fs.writeFileSync(file, "MZ not really");
		expect(await readSetupFacts(file)).toEqual({
			machine: undefined,
			productName: undefined,
			productVersion: undefined,
			fixedVersion: undefined,
		});
	});
});
