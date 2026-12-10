/**
 * The local build switch end to end in main (macOS relaunch mode on a stand-in bundle): a picked package is copied
 * and checked before anything is staged; a refused one leaves nothing behind; a paired device can neither check nor
 * install one; a checked one is staged as the update only a click here installs, with the start check. The helper's
 * real swap script then puts the previous build back when the trial build never starts, and a healthy start clears
 * the rollback slot; the launch after reports how the switch ended and clears the boot marker.
 */

import { spawn } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { receiptFixture } from "./app-update-test-rig";
import { NO_BACKGROUND_WORK } from "./background-work";
import { MAIN_TEXT, type MainTextKey } from "./i18n-text";
import type { UpdateReceipt, UpdateSwap } from "./shell-host/shell-calls";
import type { InspectBundleReply, StageBundleReply, StageBundleRequest } from "./shell-host/update-bundle";

const mocks = vi.hoisted(() => ({
	userData: { dir: "" },
	appEvents: new Map<string, Array<() => void>>(),
	spawned: [] as UpdateSwap[],
	quits: [] as Array<{ reason: string; options: unknown }>,
	inspected: undefined as InspectBundleReply | undefined,
	inspectCalls: [] as string[],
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
		sweepUpdateFiles: async () => {},
		inspectUpdateBundle: async ({ dmgPath }: { dmgPath: string }) => {
			mocks.inspectCalls.push(dmgPath);
			return mocks.inspected;
		},
		// The shell's staging: the version's folder under `updates`, the image left for main to remove.
		stageUpdateBundle: async (request: StageBundleRequest): Promise<StageBundleReply> => {
			const app = path.join(path.dirname(request.dmgPath), request.version, "Momo.app");
			fs.mkdirSync(path.join(app, "Contents"), { recursive: true });
			fs.writeFileSync(path.join(app, "Contents", "marker"), "new");
			return { staged: app };
		},
	},
	net: {},
	powerMonitor: { getSystemIdleTime: () => 0 },
	shell: {},
}));
vi.mock("./app-quit", () => ({
	confirmUpdateRestart: async () => true,
	onQuitForcedExit: () => {},
	logQuitAsked: () => {},
	requestQuit: (reason: string, options: unknown) => mocks.quits.push({ reason, options }),
}));
vi.mock("./hang-watchdog", () => ({ markMainStep: () => {} }));
vi.mock("./i18n", () => ({ mainT: (key: MainTextKey) => MAIN_TEXT[key].en }));
vi.mock("./runtime-log", () => ({ writeRuntimeLog: () => {} }));
// The shim defines Electron's `process.getSystemVersion()` from the shell's facts (`facts.os.version`); Node has none.
Object.defineProperty(process, "getSystemVersion", { value: () => "15.1.0", configurable: true });
vi.mock("./shell-host/shell-calls", async () => {
	const electron = (await import("electron")) as unknown as { updateHost: unknown };
	return {
		updateHost: () => electron.updateHost,
		systemIdleSeconds: async () => 0,
	};
});
vi.mock("./update-auth", () => ({
	clearUpdateToken: async () => {},
	storedToken: async () => undefined,
	storeUpdateToken: async () => {},
	updateAuthInfo: async () => ({}),
}));

const env = { ...process.env };

/** A launch of the app in relaunch mode on a stand-in bundle; `enabled` is Install updates automatically. */
async function launch(options: { enabled?: boolean; dataFormat?: number; pending?: object } = {}) {
	await (await import("./core/process")).stopCore();
	vi.resetModules();
	mocks.appEvents.clear();
	mocks.spawned.length = 0;
	mocks.quits.length = 0;
	mocks.inspectCalls.length = 0;
	mocks.userData.dir ||= fs.mkdtempSync(path.join(os.tmpdir(), "omp-local-build-"));
	const bundle = path.join(mocks.userData.dir, "apps", "Momo.app");
	fs.mkdirSync(path.join(bundle, "Contents"), { recursive: true });
	if (!fs.existsSync(path.join(bundle, "Contents", "marker")))
		fs.writeFileSync(path.join(bundle, "Contents", "marker"), "old");
	if (options.dataFormat !== undefined) {
		fs.writeFileSync(
			path.join(mocks.userData.dir, "data-format.json"),
			JSON.stringify({ format: options.dataFormat }),
		);
	}
	if (options.pending)
		fs.writeFileSync(path.join(mocks.userData.dir, "update-install.json"), JSON.stringify(options.pending));
	process.env.OMP_DEV_UPDATE_MODE = "relaunch";
	process.env.OMP_DEV_UPDATE_BUNDLE = bundle;
	delete process.env.OMP_DEV_UPDATE_STAGED;
	delete process.env.OMP_DEV_UPDATE_CHECK;
	const updater = await import("./app-update-host");
	await (await import("./core/process")).core().waitReady();
	updater.setupUpdater({
		manualClock: true,
		platform: "darwin",
		enabled: () => options.enabled ?? true,
		resumes: () => true,
		busy: () => false,
		asking: () => false,
		compacting: () => false,
		opening: () => false,
		backgroundWork: async () => NO_BACKGROUND_WORK,
		proxy: async () => undefined,
	});
	const quit = async () => {
		for (const listener of mocks.appEvents.get("will-quit") ?? []) listener();
		await Promise.resolve();
	};
	return { bundle, updater, quit };
}

/** A picked package on disk: a plain file named like a local build's DMG. */
function picked(name = "momo-9.9.9-arm64.dmg"): string {
	const file = path.join(mocks.userData.dir, "dist", name);
	fs.mkdirSync(path.dirname(file), { recursive: true });
	fs.writeFileSync(file, "image bytes");
	return file;
}

function inspected(over: Partial<{ bundleId: string; version: string; archs: string[] }> = {}): InspectBundleReply {
	return {
		inspected: {
			bundleId: over.bundleId ?? "com.seuput.momo",
			version: over.version ?? "9.9.9",
			minimumSystemVersion: "14.0.0",
			archs: over.archs ?? [process.arch],
		},
	};
}

const updatesEntries = () => {
	try {
		return fs.readdirSync(path.join(mocks.userData.dir, "updates")).sort();
	} catch {
		return [];
	}
};

beforeEach(() => {
	vi.useFakeTimers({ toFake: ["setInterval", "setTimeout"] });
	mocks.userData.dir = "";
	mocks.inspected = inspected();
	return () => vi.useRealTimers();
});

afterEach(async () => {
	await records.close();
	await (await import("./core/process")).stopCore();
	process.env = { ...env };
	if (mocks.userData.dir) fs.rmSync(mocks.userData.dir, { recursive: true, force: true });
});

describe("checking a picked local build", () => {
	it("refuses a paired device before touching anything", async () => {
		const { updater } = await launch();
		const file = picked();
		for (const request of [
			{ action: "inspect" as const, path: file },
			{ action: "switch" as const },
			{ action: "cancel" as const },
		]) {
			expect(await updater.localBuildRequest(request, "device")).toMatchObject({
				state: "refused",
				reason: "unsupported",
			});
		}
		expect(mocks.inspectCalls).toEqual([]);
		expect(updatesEntries()).toEqual([]);
	});

	it("refuses traversal, a link, a folder and another package type without copying", async () => {
		const { updater } = await launch();
		const file = picked();
		const link = path.join(mocks.userData.dir, "dist", "link.dmg");
		fs.symlinkSync(file, link);
		const folder = path.join(mocks.userData.dir, "dist", "folder.dmg");
		fs.mkdirSync(folder);
		for (const bad of [
			`${mocks.userData.dir}/dist/../dist/momo-9.9.9-arm64.dmg`,
			"dist/momo.dmg",
			link,
			folder,
			path.join(mocks.userData.dir, "dist", "momo-setup.exe"),
			path.join(mocks.userData.dir, "dist", "missing.dmg"),
		]) {
			expect(await updater.localBuildRequest({ action: "inspect", path: bad }, "here"), bad).toMatchObject({
				state: "refused",
				reason: "path",
			});
		}
		expect(mocks.inspectCalls).toEqual([]);
		expect(updatesEntries()).toEqual([]);
	});

	// The faked mac host checks a POSIX path; a Windows runner's temp folder is not one (local-build-core.test.ts covers Windows paths).
	it.runIf(process.platform !== "win32")(
		"refuses another CPU, the running version and an older data format, and removes its copy",
		async () => {
			const { updater } = await launch({ dataFormat: 5 });
			const other = process.arch === "arm64" ? "x64" : "arm64";
			const cases: Array<[InspectBundleReply, string]> = [
				[inspected({ archs: [other] }), "arch"],
				[inspected({ version: updater.appVersion() }), "same-version"],
				[inspected({ version: "0.0.1" }), "data-format"],
				[inspected({ bundleId: "com.example.other" }), "identity"],
				[{ error: { message: "The bundle names no executable", reason: "malformed" } }, "malformed"],
			];
			for (const [reply, reason] of cases) {
				mocks.inspected = reply;
				expect(
					await updater.localBuildRequest({ action: "inspect", path: picked() }, "here"),
					reason,
				).toMatchObject({
					state: "refused",
					reason,
				});
				expect(updatesEntries(), reason).toEqual([]);
			}
			// The private copy is what was inspected, never the picked file itself.
			expect(new Set(mocks.inspectCalls)).toEqual(
				new Set([path.join(mocks.userData.dir, "updates", "momo-0.0.0-local.dmg")]),
			);
			expect(updater.updateStatus().state).not.toBe("downloaded");
		},
	);
});

// The faked mac host checks a POSIX path; a Windows runner's temp folder is not one (local-build-core.test.ts covers Windows paths).
describe.runIf(process.platform !== "win32")("switching to a checked local build", () => {
	it("stages it for a click here only: no automatic install, no install at a quit, none from a device", async () => {
		const { updater, quit } = await launch({ enabled: true });
		expect(await updater.localBuildRequest({ action: "inspect", path: picked() }, "here")).toMatchObject({
			state: "ready",
			candidate: { version: "9.9.9", platform: "mac", arch: process.arch, file: "momo-9.9.9-arm64.dmg" },
		});
		expect(await updater.localBuildRequest({ action: "switch" }, "here")).toMatchObject({ state: "staged" });
		expect(updater.updateStatus()).toEqual({ state: "downloaded", version: "9.9.9", mode: "relaunch", local: true });
		// The image went once staged; only the staged bundle and its record stay.
		expect(updatesEntries()).toEqual(["9.9.9", "local-build-staged"]);

		// Install updates automatically is on: minutes pass, and nothing installs.
		await vi.advanceTimersByTimeAsync(40 * 60_000);
		expect(mocks.quits).toEqual([]);
		expect(updater.updateStatus()).not.toHaveProperty("restartAt");
		// A paired page's or computer's click installs nothing.
		await updater.applyUpdate("device");
		expect(mocks.quits).toEqual([]);
		// An ordinary quit leaves it staged: no swap without the start check.
		await quit();
		expect(mocks.spawned).toEqual([]);
		// The next launch removes what was never switched to.
		await launch();
		await vi.waitFor(() => expect(updatesEntries()).toEqual([]));
	});

	it("drops a staged build and its files on cancel, then a check may offer releases again", async () => {
		const { updater } = await launch();
		await updater.localBuildRequest({ action: "inspect", path: picked() }, "here");
		await updater.localBuildRequest({ action: "switch" }, "here");
		expect(await updater.localBuildRequest({ action: "cancel" }, "here")).toEqual({ state: "none" });
		expect(updater.updateStatus().state).not.toBe("downloaded");
		expect(updatesEntries()).toEqual([]);
		// A checked build that was never switched to goes too.
		await updater.localBuildRequest({ action: "inspect", path: picked() }, "here");
		expect(updatesEntries()).toEqual(["momo-0.0.0-local.dmg"]);
		await updater.localBuildRequest({ action: "cancel" }, "here");
		expect(updatesEntries()).toEqual([]);
	});
});

describe.runIf(process.platform !== "win32")("the trial start and its rollback", () => {
	/** Runs the helper the click started, as it was spawned, with an `open` stand-in that starts the app or not. */
	async function runHelper(bundle: string, request: UpdateSwap | undefined, starts: boolean): Promise<void> {
		const bin = path.join(mocks.userData.dir, "bin");
		const last = path.join(mocks.userData.dir, "bin-last");
		fs.mkdirSync(bin, { recursive: true });
		fs.mkdirSync(last, { recursive: true });
		if (!request) throw new Error("missing swap request");
		const mark = path.join(mocks.userData.dir, "app-started.json");
		const version = request.version;
		fs.writeFileSync(
			path.join(bin, "open"),
			starts
				? `#!/bin/bash\nprintf '{"version":"%s","pid":1,"at":1}' "${version}" > "${mark}.tmp" && mv "${mark}.tmp" "${mark}"\n`
				: "#!/bin/bash\nexit 0\n",
			{ mode: 0o755 },
		);
		fs.writeFileSync(path.join(last, "ditto"), '#!/bin/bash\ncp -R "$1" "$2"\n', { mode: 0o755 });
		fs.writeFileSync(path.join(last, "xattr"), "#!/bin/bash\nexit 0\n", { mode: 0o755 });
		// The app this test stands for has exited: a pid nothing runs under.
		const helperArgs = [
			path.resolve("native/momo/crates/tauri-shell/src/update_swap.sh"),
			"999999",
			request.app,
			bundle,
			request.relaunch ? "1" : "0",
			path.join(mocks.userData.dir, "updates/swap.log"),
			mark,
			version,
		];
		const { promise, resolve } = Promise.withResolvers<number | null>();
		spawn("/bin/bash", helperArgs, {
			env: { ...process.env, PATH: `${bin}:${process.env.PATH ?? ""}:${last}`, MOMO_SWAP_START_WAIT_S: "1" },
		}).on("exit", resolve);
		vi.useRealTimers();
		await promise;
	}

	it("writes the boot marker, puts the previous build back when the trial never starts, and reports it", async () => {
		const first = await launch();
		await first.updater.localBuildRequest({ action: "inspect", path: picked() }, "here");
		await first.updater.localBuildRequest({ action: "switch" }, "here");
		await first.updater.applyUpdate("here");
		expect(mocks.quits).toEqual([{ reason: "update", options: { relaunch: true, detail: "user click" } }]);
		await first.quit();
		await records.flush();
		const [helper] = mocks.spawned;
		// relaunch=1: the old bundle is kept as `.previous` until the new one marks its start.
		expect(helper?.relaunch).toBe(true);
		const marker = JSON.parse(fs.readFileSync(path.join(mocks.userData.dir, "update-install.json"), "utf8"));
		expect(marker).toMatchObject({ to: "9.9.9", mode: "relaunch", trigger: "user click", local: true });

		await runHelper(first.bundle, helper, false);
		const swapLog = fs.readFileSync(path.join(mocks.userData.dir, "updates", "swap.log"), "utf8");
		expect(swapLog).toContain("start failed; previous app restored");
		expect(fs.readFileSync(path.join(first.bundle, "Contents", "marker"), "utf8")).toBe("old");
		expect(fs.existsSync(`${first.bundle}.previous`)).toBe(false);

		// The previous build comes back up: it reports the rollback and clears the boot marker.
		vi.useFakeTimers({ toFake: ["setInterval", "setTimeout"] });
		const after = await launch();
		await after.updater.noteAppStarted();
		expect(await after.updater.localBuildRequest({ action: "state" }, "here")).toEqual({
			state: "none",
			last: { version: "9.9.9", result: "rolled back" },
		});
		expect(fs.existsSync(path.join(mocks.userData.dir, "update-install.json"))).toBe(false);
	});

	it("keeps the trial build once it starts and clears the rollback slot", async () => {
		const first = await launch();
		await first.updater.localBuildRequest({ action: "inspect", path: picked() }, "here");
		await first.updater.localBuildRequest({ action: "switch" }, "here");
		await first.updater.applyUpdate("here");
		await first.quit();
		await records.flush();
		await runHelper(first.bundle, mocks.spawned[0], true);
		expect(fs.readFileSync(path.join(first.bundle, "Contents", "marker"), "utf8")).toBe("new");
		expect(fs.existsSync(`${first.bundle}.previous`)).toBe(false);
		expect(fs.readdirSync(path.dirname(first.bundle))).toEqual(["Momo.app"]);
		const swapLog = fs.readFileSync(path.join(mocks.userData.dir, "updates", "swap.log"), "utf8");
		expect(swapLog).toMatch(/installed\nwaiting for the new app to start\nstarted\n$/);
	});
});
