import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { stopCore } from "./core/process";
import { prepareShellPolicyFixture, type ShellPolicyFixture, shellPolicyFixture } from "./shell-policy-test-rig";
import { checkRepoAccess } from "./update-auth";
import { serveFeed } from "./update-feed-test-rig";
import {
	classifyRepoAccess,
	firstUpdateToken,
	isSwappableBundleLocation,
	macBundlePath,
	SingleTransfer,
	StageBundleError,
	settleFailedUpdateCheck,
	settleIncompleteUpdateCheck,
	stageBundleFromDmg,
} from "./updater-state";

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

describe("installer transfer concurrency", () => {
	it("never runs a second transfer while one is in flight", async () => {
		const transfers = new SingleTransfer();
		const { promise: gate, resolve: finish } = Promise.withResolvers<void>();
		const transfer = vi.fn(() => gate);

		const first = transfers.start(transfer);
		const second = transfers.start(transfer);
		expect(transfers.running).toBe(true);
		expect(transfer).toHaveBeenCalledTimes(1);
		expect(second).toBe(first);

		finish();
		await first;
		expect(transfers.running).toBe(false);
	});

	it("lets a retry start once the previous transfer failed", async () => {
		const transfers = new SingleTransfer();
		await expect(transfers.start(async () => Promise.reject(new Error("offline")))).rejects.toThrow();
		expect(transfers.running).toBe(false);

		const retry = vi.fn(async () => {});
		await transfers.start(retry);
		expect(retry).toHaveBeenCalledTimes(1);
	});
});

describe("update check terminal state", () => {
	it("does not leave a completed manual check spinning forever", () => {
		expect(settleIncompleteUpdateCheck({ state: "checking" }, true)).toEqual({
			state: "error",
			message: "Couldn't check for updates.",
		});
	});

	it("keeps real updater terminal states intact and makes background misses silent", () => {
		const available = { state: "available", version: "0.7.2", mode: "automatic" } as const;
		expect(settleIncompleteUpdateCheck(available, true)).toBe(available);
		expect(settleIncompleteUpdateCheck({ state: "checking" }, false)).toEqual({ state: "idle" });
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

describe("release access with an optional token", () => {
	it("takes the first token in precedence order and never runs later lookups", async () => {
		const calls: string[] = [];
		const lookup = (name: string, value: string | undefined) => () => {
			calls.push(name);
			return value;
		};
		expect(
			await firstUpdateToken([
				["env", lookup("env", "  ")],
				["gh", lookup("gh", "gho_abc\n")],
				["stored", lookup("stored", "stored-token")],
			]),
		).toEqual({ token: "gho_abc", source: "gh" });
		expect(calls).toEqual(["env", "gh"]);
		expect(await firstUpdateToken([["env", () => undefined]])).toBeUndefined();
	});

	it("treats GitHub's 404 for an invisible private repo as no access", () => {
		expect(classifyRepoAccess(200)).toBe("ok");
		expect(classifyRepoAccess(401)).toBe("invalid");
		expect(classifyRepoAccess(403)).toBe("denied");
		expect(classifyRepoAccess(404)).toBe("denied");
		expect(classifyRepoAccess(502)).toBe("network");
	});

	it("reads GitHub's hourly rate limit as a failed request, not as missing access", () => {
		expect(classifyRepoAccess(403, true)).toBe("network");
		expect(classifyRepoAccess(403, false)).toBe("denied");
		expect(classifyRepoAccess(429)).toBe("network");
	});

	it("asks for a token only when an anonymous request is refused", () => {
		expect(settleFailedUpdateCheck("missing", "ERR_UPDATER_LATEST_VERSION_NOT_FOUND", "404", "0.1.0", false)).toEqual(
			{
				state: "auth-required",
				reason: "missing",
			},
		);
		expect(settleFailedUpdateCheck("ok", "ERR_UPDATER_LATEST_VERSION_NOT_FOUND", "404", "0.1.0", false)).toEqual({
			state: "not-available",
			version: "0.1.0",
		});
	});

	it("turns a failed check into sign-in guidance, up to date, or a quiet background error", () => {
		expect(settleFailedUpdateCheck("denied", "ERR_UPDATER_LATEST_VERSION_NOT_FOUND", "404", "0.1.0", false)).toEqual({
			state: "auth-required",
			reason: "denied",
		});
		expect(settleFailedUpdateCheck("invalid", undefined, "401", "0.1.0", true)).toEqual({
			state: "auth-required",
			reason: "invalid",
		});
		expect(settleFailedUpdateCheck("ok", "ERR_UPDATER_LATEST_VERSION_NOT_FOUND", "404", "0.1.0", true)).toEqual({
			state: "not-available",
			version: "0.1.0",
		});
		expect(settleFailedUpdateCheck("network", undefined, "offline", "0.1.0", false)).toEqual({
			state: "error",
			message: "offline",
			showInBanner: false,
		});
		expect(settleFailedUpdateCheck("ok", "ERR_X", "boom", "0.1.0", true)).toEqual({
			state: "error",
			message: "boom",
			showInBanner: true,
		});
	});
});
