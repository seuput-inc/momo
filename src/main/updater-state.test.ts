import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { updateOwner } from "./app-update-test-rig";
import { core, stopCore } from "./core/process";
import {
	isSwappableBundleLocation,
	macBundlePath,
	StageBundleError,
	stageBundleFromDmg,
} from "./shell-host/update-bundle";
import { prepareShellPolicyFixture, type ShellPolicyFixture, shellPolicyFixture } from "./shell-policy-test-rig";
import { serveFeed } from "./update-feed-test-rig";
import { checkRepoAccess } from "./update-release";

vi.mock("electron", () => ({ app: {}, safeStorage: {} }));

let files: ShellPolicyFixture;
beforeAll(async () => {
	if (process.platform === "win32") return;
	await prepareShellPolicyFixture();
	files = await shellPolicyFixture();
}, 120_000);
afterAll(async () => {
	await files?.close();
	await stopCore();
});

function sweepInstallerPartials(directory: string, activePartial?: string): Promise<string[]> {
	const asset = activePartial && path.basename(activePartial, ".partial");
	return files.call("app.sweepUpdateFiles", { directory, area: "downloads", asset });
}

describe("update repository access", () => {
	it("asks the canonical repository through the core, without a token", async () => {
		const feed = await serveFeed({ body: "{}" });
		try {
			expect(await checkRepoAccess(undefined)).toBe("ok");
			expect(feed.requests.map(request => request.url)).toEqual(["https://api.github.com/repos/seuput-inc/momo"]);
			expect(feed.requests[0]?.headers).toMatchObject({
				accept: "application/vnd.github+json",
				"x-github-api-version": "2022-11-28",
			});
			expect(feed.requests[0]?.headers.authorization).toBeUndefined();
		} finally {
			await feed.close();
		}
	});

	it("reads GitHub's hourly limit as a failed request and a refused token as invalid", async () => {
		const limited = await serveFeed({ status: 403, body: "{}" });
		try {
			// The stand-in sends no rate-limit header: a plain 403 is no access.
			expect(await checkRepoAccess("abc")).toBe("denied");
			expect(limited.requests[0]?.headers.authorization).toBe("Bearer abc");
		} finally {
			await limited.close();
		}
		const refused = await serveFeed({ status: 401, body: "{}" });
		try {
			expect(await checkRepoAccess("abc")).toBe("invalid");
		} finally {
			await refused.close();
		}
	});
});

describe.runIf(process.platform !== "win32")("macOS DMG download partials", () => {
	it("sweeps a superseded partial without touching the current version", async () => {
		const dir = fs.mkdtempSync(path.join(os.tmpdir(), "momo-dmg-name-"));
		try {
			const stale = "momo-0.18.0-arm64.dmg.partial";
			fs.writeFileSync(path.join(dir, stale), "");
			const active = path.join(dir, "momo-0.18.1-arm64.dmg.partial");
			expect(await sweepInstallerPartials(dir, active)).toEqual([stale]);
		} finally {
			fs.rmSync(dir, { recursive: true, force: true });
		}
	});
});

describe("macOS DMG staging reply", () => {
	const request = {
		dmgPath: "/profile/updates/release.dmg",
		version: "0.18.0",
		ownBundle: "/Applications/Momo.app",
	};

	it("returns the verified path and preserves typed refusals for the localized updater", async () => {
		const staged = "/profile/updates/0.18.0/Momo.app";
		await expect(stageBundleFromDmg(request, async () => ({ staged }))).resolves.toBe(staged);
		for (const reason of ["mount", "missing", "copy", "compatibility", "verify"] as const) {
			const failure = stageBundleFromDmg(request, async () => ({ error: { reason, message: "refused" } }));
			await expect(failure).rejects.toBeInstanceOf(StageBundleError);
			await expect(failure).rejects.toMatchObject({ reason, message: "refused" });
		}
	});

	it.runIf(process.platform !== "win32")("keeps the macOS filesystem error in the failure detail", async () => {
		const failure = stageBundleFromDmg(request, async () => ({
			error: { errno: -2, message: "rmdir '/mount'" },
		}));
		await expect(failure).rejects.toThrow("ENOENT: no such file or directory, rmdir '/mount'");
	});

	it("keeps cleanup and detach failures distinct from a localized staging refusal", async () => {
		const failure = stageBundleFromDmg(request, async () => ({
			error: {
				message: "Could not detach the update disk image",
				errors: [
					{ reason: "compatibility", message: "incompatible" },
					{ reason: "mount", message: "detach failed" },
					{ reason: "mount", message: "forced detach failed" },
				],
			},
		}));
		await expect(failure).rejects.toBeInstanceOf(AggregateError);
		await expect(failure).rejects.toMatchObject({
			errors: [{ reason: "compatibility" }, { reason: "mount" }, { reason: "mount" }],
		});
		await expect(stageBundleFromDmg(request, async () => ({ error: { message: "rmdir refused" } }))).rejects.toThrow(
			"rmdir refused",
		);
	});
});

describe("in-place macOS swap", () => {
	it("finds the bundle only from its own Contents/MacOS executable", () => {
		expect(macBundlePath("/Applications/momo.app/Contents/MacOS/momo")).toBe("/Applications/momo.app");
		expect(macBundlePath("/usr/local/bin/momo")).toBeUndefined();
	});

	it("refuses read-only disk images and translocated copies", () => {
		expect(isSwappableBundleLocation("/Applications/momo.app")).toBe(true);
		expect(isSwappableBundleLocation("/Users/me/Applications/momo.app")).toBe(true);
		expect(isSwappableBundleLocation("/Volumes/momo 0.2.1/momo.app")).toBe(false);
		expect(isSwappableBundleLocation("/private/var/folders/x/AppTranslocation/ABC/d/momo.app")).toBe(false);
	});
});

// The transfer itself (resume, hash, stall) is the core's: crates/core/src/update_feed/net_tests.rs.

describe.runIf(process.platform !== "win32")("installer debris sweep", () => {
	const ENTRIES = [
		"momo-0.9.7.dmg.download-4242",
		"momo-0.9.8.dmg.download-99",
		"momo-0.9.8.dmg.partial",
		"momo-0.9.7 (1).dmg.partial",
		"holiday.dmg.partial",
		"notes.partial",
		"install-momo.dmg.download-1",
		"momo-0.9.9-arm64.dmg",
	];
	let dir: string;

	beforeEach(() => {
		dir = fs.mkdtempSync(path.join(os.tmpdir(), "momo-downloads-"));
		for (const name of ENTRIES) fs.writeFileSync(path.join(dir, name), "x");
	});

	afterEach(() => {
		fs.rmSync(dir, { recursive: true, force: true });
	});

	it("clears PID-keyed orphans that no restart could ever continue", async () => {
		expect((await sweepInstallerPartials(dir)).sort()).toEqual([
			"momo-0.9.7.dmg.download-4242",
			"momo-0.9.8.dmg.download-99",
		]);
	});

	it("keeps every current-name partial while nothing is downloading", async () => {
		await sweepInstallerPartials(dir);
		expect(fs.existsSync(path.join(dir, "momo-0.9.8.dmg.partial"))).toBe(true);
	});

	it("drops a superseded release's partial once the current download names its own", async () => {
		const active = path.join(dir, "momo-0.9.9-arm64.dmg.partial");
		fs.writeFileSync(active, "x");
		const removed = await sweepInstallerPartials(dir, active);
		expect(removed.sort()).toEqual([
			"momo-0.9.7 (1).dmg.partial",
			"momo-0.9.7.dmg.download-4242",
			"momo-0.9.8.dmg.download-99",
			"momo-0.9.8.dmg.partial",
		]);
		expect(fs.existsSync(active)).toBe(true);
	});

	it("leaves files the updater never wrote where they are", async () => {
		const active = path.join(dir, "momo-0.9.9-arm64.dmg.partial");
		await sweepInstallerPartials(dir, active);
		await sweepInstallerPartials(dir);
		for (const name of [
			"holiday.dmg.partial",
			"notes.partial",
			"install-momo.dmg.download-1",
			"momo-0.9.9-arm64.dmg",
		]) {
			expect(fs.existsSync(path.join(dir, name)), name).toBe(true);
		}
	});

	it("says nothing when the downloads directory doesn't exist yet", async () => {
		expect(await sweepInstallerPartials(path.join(dir, "absent"))).toEqual([]);
	});
});

describe("repository access against the release feed", () => {
	it.each([
		[200, false, "ok"],
		[401, false, "invalid"],
		[403, false, "denied"],
		[404, false, "denied"],
		[502, false, "network"],
		[403, true, "network"],
		[429, false, "network"],
	] as const)("classifies HTTP %d with exhausted quota %s as %s", async (status, limited, expected) => {
		const feed = await serveFeed({ status, body: "{}", headers: limited ? { "x-ratelimit-remaining": "0" } : {} });
		try {
			expect(await checkRepoAccess(undefined)).toBe(expected);
		} finally {
			await feed.close();
		}
	});
});

describe("the core's check and transfer", () => {
	const profile = fs.mkdtempSync(path.join(os.tmpdir(), "update-state-"));
	afterAll(() => fs.rmSync(profile, { recursive: true, force: true }));
	it("waits for the owner during restore and serves all updater page commands without a Node port", async () => {
		const { IPC_POLICY } = await import("./web/ipc-policy");
		await core().call("ipc.start", { policy: IPC_POLICY, userData: profile });
		const invoke = async (channel: string, args: unknown[] = []) =>
			(
				await core().call<{ value: unknown }>("ipc.call", {
					caller: { key: "w1", window: 1 },
					channel,
					dir: "invoke",
					args,
				})
			).result.value;
		const first = invoke("updater:getStatus");
		let saved: string | null = null;
		const owner = await updateOwner(profile, (q, item) => {
			switch (q) {
				case "lookup":
					return { info: { version: "0.1.0", mode: "automatic" } };
				case "access":
					return "ok";
				case "tokenInfo":
					return { source: item.source, hasStoredToken: saved !== null };
				case "storedToken":
					return saved;
				case "saveToken":
					saved = String(item.token);
					return null;
				case "clearToken":
					saved = null;
					return null;
				default:
					return null;
			}
		});
		try {
			expect(await first).toEqual({ state: "idle" });
			expect(await invoke("updater:installMode")).toBe("automatic");
			expect(await invoke("updater:check")).toEqual({ state: "not-available", version: "0.1.0" });
			expect(await invoke("updater:download")).toEqual(await owner.call("status"));
			await invoke("updater:apply");
			await invoke("updater:postpone");
			expect(await invoke("updater:localBuild", [{ action: "state" }])).toEqual({ state: "none" });
			expect(await invoke("updater:authTest", ["pasted"])).toEqual({ source: null, access: "ok" });
			expect(await invoke("updater:authSave", ["  saved  "])).toEqual({ source: "stored", access: "ok" });
			expect(saved).toBe("saved");
			expect(await invoke("updater:authInfo")).toMatchObject({ hasStoredToken: true });
			expect(await invoke("updater:authClear")).toMatchObject({ hasStoredToken: false });
		} finally {
			owner.close();
		}
	});
	it.each([
		["denied", "ERR_UPDATER_LATEST_VERSION_NOT_FOUND", false, { state: "auth-required", reason: "missing" }],
		["invalid", "other", true, { state: "auth-required", reason: "invalid" }],
		["ok", "ERR_UPDATER_LATEST_VERSION_NOT_FOUND", true, { state: "not-available", version: "0.1.0" }],
		["network", "other", false, { state: "error", message: "offline", showInBanner: false }],
		["ok", "other", true, { state: "error", message: "offline", showInBanner: true }],
	] as const)("settles %s / %s (manual %s)", async (access, code, manual, expected) => {
		const owner = await updateOwner(profile, q =>
			q === "lookup" ? { error: { code, message: "offline" } } : q === "access" ? access : null,
		);
		try {
			expect(await owner.call("check", { manual })).toEqual(expected);
		} finally {
			owner.close();
		}
	});
	it("tries a rejected login anonymously once and reports invalid when the repo is still private", async () => {
		const authenticated: boolean[] = [];
		const owner = await updateOwner(profile, (question, item) => {
			if (question === "storedToken") return "test-login";
			if (question === "lookup") {
				authenticated.push(typeof item.token === "string");
				return { error: { code: "lookup", message: "access", detail: "denied" } };
			}
			if (question === "access") return item.token ? "invalid" : "denied";
			if (question === "scrub") return "denied";
			return null;
		});
		try {
			expect(await owner.call("check")).toEqual({ state: "auth-required", reason: "invalid" });
			expect(authenticated).toEqual([true, false]);
		} finally {
			owner.close();
		}
	});
	it("settles checks that return no release information", async () => {
		const owner = await updateOwner(profile, q => (q === "lookup" ? { skipped: true, message: "no result" } : null));
		try {
			expect(await owner.call("check", { manual: true })).toEqual({ state: "error", message: "no result" });
			expect(await owner.call("check", { manual: false })).toEqual({ state: "idle" });
		} finally {
			owner.close();
		}
	});
	it("a transfer already running keeps its status, and a failed transfer can be retried", async () => {
		const gate = Promise.withResolvers<unknown>();
		const transfer = vi
			.fn()
			.mockImplementationOnce(() => gate.promise)
			.mockResolvedValue(null);
		const info = { version: "1.0.0", mode: "manual" };
		const owner = await updateOwner(
			profile,
			q => (q === "lookup" ? { info, installer: { file: { size: 128 } } } : q === "transfer" ? transfer() : null),
			"manual",
		);
		try {
			expect(await owner.call("check")).toMatchObject({ state: "available" });
			const first = owner.call("download");
			await vi.waitFor(() => expect(transfer).toHaveBeenCalledTimes(1));
			expect(await owner.call("download")).toMatchObject({ state: "downloading" });
			gate.resolve({ failure: { state: "error", message: "offline" }, reason: "offline" });
			expect(await first).toMatchObject({ state: "error" });
			await owner.call("check");
			expect(await owner.call("download")).toMatchObject({ state: "downloaded" });
			expect(transfer).toHaveBeenCalledTimes(2);
		} finally {
			owner.close();
		}
	});
});
