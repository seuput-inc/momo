import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { updateOwner } from "./app-update-test-rig";
import { inspectLocalBuild, LOCAL_BUILD_COPY, removeStagedFolder } from "./local-build";

let dir: string;

beforeEach(() => {
	dir = fs.mkdtempSync(path.join(os.tmpdir(), "momo-local-build-"));
});
afterEach(() => fs.rmSync(dir, { recursive: true, force: true }));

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

it("checks the Windows copy's PE facts and keeps that installer until the staged switch is cancelled", async () => {
	const pick = path.join(dir, "picked.exe");
	const setup = fs.readFileSync(
		path.join(__dirname, "../../native/momo/crates/core/src/app_update/local/pe32.fixture"),
	);
	setup.writeUInt16LE(process.arch === "arm64" ? 0xaa64 : 0x14c, 0x84);
	fs.writeFileSync(pick, setup);
	const copy = path.join(dir, "updates", LOCAL_BUILD_COPY.windows);
	const owner = await updateOwner(dir, (ask, item) => {
		if (ask === "prepareLocal") return { platform: "windows", copy };
		if (ask === "inspectLocal") return inspectLocalBuild(item, "0.1.0");
		if (ask === "stageLocal") return {};
		throw new Error(ask);
	});
	try {
		const inspect = () => owner.call("localBuild", { action: "inspect", path: pick });
		expect(await inspect()).toMatchObject({
			state: "ready",
			candidate: { version: "0.3.0-beta.1", file: "picked.exe" },
		});
		expect(await owner.call("localBuild", { action: "switch" })).toMatchObject({ state: "staged" });
		fs.writeFileSync(pick, "replacement");
		expect(await inspect()).toMatchObject({ state: "refused", reason: "busy" });
		expect(fs.readFileSync(copy)).toEqual(setup);
	} finally {
		owner.close();
	}
});
