/**
 * macOS relaunch mode: a version whose start failed (`update-start-failed.json`) is never installed by an ordinary quit
 * or the quit watchdog's forced exit (the helper would run with no relaunch, remove the previous app at once and check
 * nothing); only "Restart & install" installs it, with the start check. Any other staged version installs at a quit as
 * before (updater.ts `launchStagedSwap`).
 */

import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { receiptFixture } from "./app-update-test-rig";
import { NO_BACKGROUND_WORK } from "./background-work";
import { MAIN_TEXT, type MainTextKey } from "./i18n-text";
import type { UpdateReceipt, UpdateSwap } from "./shell-host/shell-calls";

const mocks = vi.hoisted(() => ({
	userData: { dir: "" },
	appEvents: new Map<string, Array<() => void>>(),
	forcedExit: [] as Array<() => void>,
	spawned: [] as UpdateSwap[],
	runtimeLog: [] as Array<{ message: string; details: Record<string, unknown> }>,
}));

const records = receiptFixture(
	() => mocks.userData.dir,
	() => "0.44.0",
	() => [],
);

vi.mock("./local/git/exec", async importOriginal => ({
	...(await importOriginal<typeof import("./local/git/exec")>()),
	ghRunner: async () => null,
}));
vi.mock("electron", () => ({
	app: {
		isPackaged: false,
		getVersion: () => "0.44.0",
		getPath: () => mocks.userData.dir,
		on: (event: string, listener: () => void) => {
			mocks.appEvents.set(event, [...(mocks.appEvents.get(event) ?? []), listener]);
		},
	},
	BrowserWindow: { getAllWindows: () => [] },
	updateHost: {
		updateReceipt: (r: UpdateReceipt) => records.receipt(r),
		sweepUpdateFiles: async () => {},
		startUpdateSwap: async (request: UpdateSwap) => {
			mocks.spawned.push(request);
			return records.receipt({
				action: "record",
				mode: "relaunch",
				trigger: request.trigger,
				local: request.local,
				version: request.version,
			});
		},
	},
	net: {},
	powerMonitor: { getSystemIdleTime: () => 0 },
	shell: {},
}));
vi.mock("./app-quit", () => ({
	confirmUpdateRestart: async () => true,
	onQuitForcedExit: (listener: () => void) => mocks.forcedExit.push(listener),
	logQuitAsked: () => {},
	requestQuit: () => {},
}));
vi.mock("./hang-watchdog", () => ({ markMainStep: () => {} }));
vi.mock("./i18n", () => ({ mainT: (key: MainTextKey) => MAIN_TEXT[key].en }));
vi.mock("./runtime-log", () => ({
	writeRuntimeLog: (report: { message: string; details: Record<string, unknown> }) => mocks.runtimeLog.push(report),
}));
vi.mock("./update-auth", () => ({
	clearUpdateToken: async () => {},
	storedToken: async () => undefined,
	storeUpdateToken: async () => {},
	updateAuthInfo: async () => ({}),
}));

const env = { ...process.env };

/** A launch on a stand-in bundle with `staged` staged; `failed` is the version recorded as failed to start (or none). */
async function launch(staged: string, failed?: string) {
	await (await import("./core/process")).stopCore();
	vi.resetModules();
	mocks.appEvents.clear();
	mocks.forcedExit.length = 0;
	mocks.spawned.length = 0;
	mocks.runtimeLog.length = 0;
	mocks.userData.dir = fs.mkdtempSync(path.join(os.tmpdir(), "omp-updater-held-"));
	const bundle = path.join(mocks.userData.dir, "apps", "Stand-in.app");
	const stagedBundle = path.join(mocks.userData.dir, "updates", staged, "Stand-in.app");
	fs.mkdirSync(bundle, { recursive: true });
	fs.mkdirSync(stagedBundle, { recursive: true });
	if (failed) {
		fs.writeFileSync(
			path.join(mocks.userData.dir, "update-start-failed.json"),
			JSON.stringify({ version: failed, count: 1, at: 1 }),
		);
	}
	process.env.OMP_DEV_UPDATE_MODE = "relaunch";
	process.env.OMP_DEV_UPDATE_BUNDLE = bundle;
	process.env.OMP_DEV_UPDATE_STAGED = stagedBundle;
	process.env.OMP_DEV_UPDATE_STAGED_VERSION = staged;
	// Each launch needs fresh updater state after resetModules.
	const updater = await import("./app-update-host");
	await (await import("./core/process")).core().waitReady();
	updater.setupUpdater({
		manualClock: true,
		platform: "darwin",
		enabled: () => false,
		resumes: () => true,
		busy: () => false,
		asking: () => false,
		compacting: () => false,
		opening: () => false,
		backgroundWork: async () => NO_BACKGROUND_WORK,
		proxy: async () => undefined,
	});
	const quit = () => {
		for (const listener of mocks.appEvents.get("will-quit") ?? []) listener();
	};
	return { bundle, stagedBundle, updater, applyUpdate: updater.applyUpdate, quit };
}

afterEach(async () => {
	await records.close();
	await (await import("./core/process")).stopCore();
	process.env = { ...env };
	fs.rmSync(mocks.userData.dir, { recursive: true, force: true });
});

beforeEach(() => {
	vi.useFakeTimers({ toFake: ["setInterval", "setTimeout"] });
	return () => vi.useRealTimers();
});

describe("a quit with a staged version that failed to start before", () => {
	it("adds notes to a restored installer only after a lookup of its exact version", async () => {
		const version = "99.0.0";
		const { updater } = await launch(version, version);
		// A static spy would patch the feed from before launch reset the module graph.
		const feed = await import("./update-release");
		const lookup = vi.spyOn(feed, "lookupRelease");
		process.env.OMP_DEV_UPDATE_CHECK = "1";
		const summary = { ko: "설치가 빨라졌습니다.", en: "Installation is faster." };
		const candidate = (releaseVersion: string) => ({
			version: releaseVersion,
			releaseName: `v${releaseVersion}`,
			releaseDate: "2026-11-01T00:00:00.000Z",
			notes: `${summary.ko}\n\n---\n\n${summary.en}`,
			file: { name: feed.UPDATE_ASSETS.mac, size: 120, sha512: "x" },
			assetUrl: "https://api.github.com/repos/example/example/releases/assets/1",
			minimumSystemVersion: "23.0.0",
			macDownloadName: `momo-${releaseVersion}-arm64.dmg`,
		});
		const restored = { state: "downloaded", mode: "relaunch", version };
		try {
			expect(updater.updateStatus()).toEqual(restored);
			lookup.mockResolvedValueOnce(candidate(updater.appVersion()));
			expect(await updater.checkForUpdate()).toEqual(restored);
			lookup.mockResolvedValueOnce(candidate(version));
			expect(await updater.checkForUpdate()).toEqual({ ...restored, summary });
		} finally {
			lookup.mockRestore();
		}
	});

	it("starts no swap at an ordinary quit, and says so", async () => {
		const { quit } = await launch("0.45.0", "0.45.0");
		quit();
		expect(mocks.spawned).toEqual([]);
		const skipped = mocks.runtimeLog.find(report => report.details.event === "skipped");
		expect(skipped?.details).toMatchObject({ reason: "start failed before", version: "0.45.0" });
		expect(fs.existsSync(path.join(mocks.userData.dir, "update-install.json"))).toBe(false);
	});

	it("starts no swap at the quit watchdog's forced exit either", async () => {
		await launch("0.45.0", "0.45.0");
		for (const listener of mocks.forcedExit) listener();
		expect(mocks.spawned).toEqual([]);
	});

	it("an automatic restart cannot bypass the held version at a forced exit", async () => {
		const { updater } = await launch("0.45.0", "0.45.0");
		updater.restartIntoUpdate("auto");
		for (const listener of mocks.forcedExit) listener();
		expect(mocks.spawned).toEqual([]);
	});

	it("a forced exit starts an eligible swap once, including when will follows", async () => {
		const { stagedBundle, quit } = await launch("0.46.0");
		for (const listener of mocks.forcedExit) listener();
		quit();
		expect(mocks.spawned).toEqual([
			{ app: stagedBundle, version: "0.46.0", relaunch: false, trigger: "quit", local: false },
		]);
	});

	it("still installs it, with the start check, when a person pressed Restart & install", async () => {
		const { stagedBundle, applyUpdate, quit } = await launch("0.45.0", "0.45.0");
		await applyUpdate();
		quit();
		expect(mocks.spawned).toHaveLength(1);
		expect(mocks.spawned[0]).toEqual({
			app: stagedBundle,
			relaunch: true,
			version: "0.45.0",
			trigger: "user click",
			local: false,
		});
		for (const listener of mocks.forcedExit) listener();
		expect(mocks.spawned).toHaveLength(1);
	});

	it("installs another staged version at a quit as before", async () => {
		const { quit } = await launch("0.46.0", "0.45.0");
		quit();
		expect(mocks.spawned).toHaveLength(1);
		expect(mocks.spawned[0]?.relaunch).toBe(false);
	});
});
