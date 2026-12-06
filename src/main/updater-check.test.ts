/**
 * A Check for Updates the person starts while the background check is still running. The two used to run side by
 * side: the background one settled the shared "checking" state as a quiet idle, and the person's one then found
 * nothing to settle, so the sidebar card said "Checking for updates…" for good (desktop.e2e "Check for Updates…",
 * 2 of 16 runs on a loaded Windows PC).
 */
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import type { UpdateStatus } from "../shared/ipc-types";
import { NO_BACKGROUND_WORK } from "./background-work";
import { MAIN_TEXT, type MainTextKey } from "./i18n-text";
import type * as UpdateRelease from "./update-release";
import type { PlatformRelease } from "./update-release";
import { checkForUpdate, onUpdateStatus, setupUpdater, type UpdaterIpcHandlers } from "./updater";

const mocks = vi.hoisted(() => {
	let pending: PromiseWithResolvers<PlatformRelease> | null = null;
	return {
		sent: [] as UpdateStatus[],
		userData: { dir: "" },
		checks: 0,
		// The core's release lookup, answered when the test says.
		lookupRelease: () => {
			mocks.checks++;
			pending = Promise.withResolvers<PlatformRelease>();
			return pending.promise;
		},
		answer: (release: PlatformRelease) => pending?.resolve(release),
	};
});

vi.mock("./local/git/exec", async importOriginal => ({
	...(await importOriginal<typeof import("./local/git/exec")>()),
	ghRunner: async () => null,
}));
vi.mock("electron", () => ({
	app: { isPackaged: true, getVersion: () => "0.44.0", getPath: () => mocks.userData.dir, on: () => {} },
	BrowserWindow: {
		getAllWindows: () => [
			{
				isFocused: () => false,
				webContents: { send: (_channel: string, status: UpdateStatus) => mocks.sent.push(status) },
			},
		],
	},
	powerMonitor: { getSystemIdleTimeAsync: async () => 0 },
	shell: {},
}));
vi.mock("./update-release", async importOriginal => ({
	...(await importOriginal<typeof UpdateRelease>()),
	lookupRelease: () => mocks.lookupRelease(),
	setUpdateNetwork: () => {},
}));
vi.mock("./shell-host/shell-calls", () => ({ systemIdleSeconds: async () => 0, updateHost: () => ({}) }));
vi.mock("./app-quit", () => ({
	confirmUpdateRestart: async () => true,
	onQuitForcedExit: () => {},
	logQuitAsked: () => {},
	requestQuit: () => {},
}));
vi.mock("./hang-watchdog", () => ({ markMainStep: () => {} }));
vi.mock("./i18n", () => ({ mainT: (key: MainTextKey) => MAIN_TEXT[key].en }));
vi.mock("./runtime-log", () => ({ writeRuntimeLog: () => {} }));
vi.mock("./update-auth", () => ({
	GITHUB_API_REPO: "https://api.github.com/repos/example/example",
	checkRepoAccess: async () => "ok",
	clearUpdateToken: async () => {},
	storedToken: async () => undefined,
	storeUpdateToken: async () => {},
	updateAuthInfo: async () => ({}),
}));

let updaterIpc: UpdaterIpcHandlers;

beforeAll(async () => {
	vi.useFakeTimers({ toFake: ["Date", "setTimeout", "setInterval"] });
	mocks.userData.dir = fs.mkdtempSync(path.join(os.tmpdir(), "omp-updater-check-"));
	onUpdateStatus(status => mocks.sent.push(status));
	await (await import("./core/process")).core().waitReady();
	updaterIpc = setupUpdater({
		manualClock: true,
		platform: "win32",
		enabled: () => false,
		resumes: () => true,
		busy: () => false,
		asking: () => false,
		compacting: () => false,
		opening: () => false,
		backgroundWork: async () => NO_BACKGROUND_WORK,
		proxy: async () => undefined,
	});
});

afterAll(async () => {
	await (await import("./core/process")).stopCore();
	vi.useRealTimers();
	fs.rmSync(mocks.userData.dir, { recursive: true, force: true });
});

describe("Check for Updates while the background check runs", () => {
	it("ends with the check's outcome, never left checking or quietly idle, and asks GitHub once", async () => {
		// The first background check, three seconds after launch, is waiting on the release feed.
		const background = checkForUpdate(false);
		await vi.waitFor(() => expect(mocks.checks).toBe(1));
		const manual = updaterIpc.check();
		await vi.waitFor(() => expect(mocks.sent.at(-1)?.state).toBe("checking"));
		expect(mocks.sent.at(-1)?.state).toBe("checking");
		mocks.answer({
			version: "0.44.0",
			releaseDate: "2026-11-01T00:00:00.000Z",
			releaseName: "v0.44.0",
			notes: "",
			file: { name: "momo-windows-setup.exe", size: 1, sha512: "x" },
			assetUrl: "https://api.github.com/repos/example/example/releases/assets/1",
		});
		const settled = (await manual) as UpdateStatus;
		// GitHub's newest is the running version: the person who asked hears so.
		expect(settled).toEqual({ state: "not-available", version: "0.44.0" });
		expect(await background).toEqual(settled);
		expect(mocks.sent.at(-1)).toEqual(settled);
		expect(mocks.checks).toBe(1);
	});
});
