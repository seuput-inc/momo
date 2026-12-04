// The chats workspace (`fs.defaultWorkspace`, core `paths.rs`) on a clean home, through the real core.
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, afterEach, describe, expect, it } from "vitest";
import { stopCore } from "./core/process";
import { defaultWorkspace } from "./default-workspace";

const home = mkdtempSync(join(tmpdir(), "momo-chats-home-"));
// The setup file's own Momo home would stand in for the faked one (src/main/momo-paths.ts).
const saved = {
	HOME: process.env.HOME,
	USERPROFILE: process.env.USERPROFILE,
	OMP_GUI_TEST_MOMO_HOME: process.env.OMP_GUI_TEST_MOMO_HOME,
};

afterEach(() => {
	for (const [key, value] of Object.entries(saved)) {
		if (value === undefined) delete process.env[key];
		else process.env[key] = value;
	}
});

afterAll(async () => {
	await stopCore();
	rmSync(home, { recursive: true, force: true });
});

describe("the chats workspace", () => {
	it("is ~/momo/chats, and a clean home gets no ~/.omp", async () => {
		process.env.HOME = home;
		process.env.USERPROFILE = home;
		delete process.env.OMP_GUI_TEST_MOMO_HOME;
		const chats = join(home, "momo", "chats");
		expect(await defaultWorkspace(false)).toBe(chats);
		expect(existsSync(join(home, "momo"))).toBe(false);
		expect(await defaultWorkspace()).toBe(chats);
		expect(existsSync(chats)).toBe(true);
		expect(existsSync(join(home, ".omp"))).toBe(false);
	});
});
