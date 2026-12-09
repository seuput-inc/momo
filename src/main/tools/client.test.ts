import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, describe, expect, it, vi } from "vitest";
import { core, stopCore } from "../core/process";
import { writeFakeBin } from "../test-fake-omp";
import { ToolsClient, type ToolsOpts } from "./client";

/** Between scheduled checks while all is well (`CHECK_INTERVAL_MS` of `tools/mod.rs`). */
const CHECK_INTERVAL_MS = 4 * 60 * 60 * 1000;

const userData = mkdtempSync(join(tmpdir(), "momo-tools-client-"));

const opts: ToolsOpts = {
	platform: "darwin",
	arch: "arm64",
	toolsDir: join(userData, "tools"),
	userData,
	appVersion: "0.0.0",
	testedOmp: "18.22.2",
	automatic: false,
	scheduled: { omp: true, cli: false, ext: false },
	manual: true,
	bunInstall: join(userData, "bun"),
};

afterAll(() => {
	stopCore();
	rmSync(userData, { recursive: true, force: true });
});

const asks = {
	refreshPath: async () => {},
	ompResolution: async () => ({
		ok: false as const,
		error: "omp was not found",
		reason: { kind: "not-found" as const },
	}),
	ompReady: () => {},
	firstTab: async () => {},
	releaseHelpers: async () => {},
	resume: async () => {},
	applyExtensionUpdate: () => {},
	notify: () => {},
	stock: async () => null,
	workspaceDirs: () => [],
};

/**
 * Lets the core's items reach main (the hub's worker pings on a turn of the event loop) until `done` holds. Bound by
 * wall time, not turns: setup's first pass is a real detection of this machine, which takes seconds on a CI runner.
 */
async function until(done: () => boolean): Promise<void> {
	const deadline = Date.now() + 60_000;
	while (!done() && Date.now() < deadline) await new Promise<void>(next => setImmediate(next));
	expect(done()).toBe(true);
}

describe("ToolsClient against the real core", () => {
	it("reads the state at once, and main's fake timers drive the core's schedule", async () => {
		vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
		const timers = vi.spyOn(globalThis, "setTimeout");
		const armed = () => timers.mock.calls.map(([, ms]) => ms);
		// The 4 h check timers (setup's first detection also arms its step's bound while it runs).
		const checks = () => armed().filter(ms => ms === CHECK_INTERVAL_MS);
		const client = new ToolsClient({
			opts,
			asks,
			onState: () => {},
		});
		try {
			const state = client.state();
			expect(state.setup).toMatchObject({
				platform: "darwin",
				automatic: false,
				ompReady: false,
				requiredRunning: false,
			});
			expect(state.setup.items.map(item => [item.id, item.phase])).toEqual(
				["bun", "git", "omp", "gh", "node", "agent-desktop", "tailscale"].map(id => [id, "checking"]),
			);
			expect(state.omp).toMatchObject({ enabled: true, scheduled: true, phase: "idle", held: null });
			expect(state.cli).toEqual({ enabled: true, scheduled: false, tools: [] });
			expect(client.start()).toBe(true);
			// Setup's first pass (a detection on this machine), then the launch tick's pass; then the 4 h timer was armed.
			await until(() => checks().length === 1);
			await until(() => vi.getTimerCount() === 1);
			expect(client.state().setup.items.every(item => item.phase !== "checking")).toBe(true);
			// The timer fires in the core: the next tick runs its pass and arms the next 4 h.
			await vi.advanceTimersByTimeAsync(CHECK_INTERVAL_MS);
			await until(() => checks().length === 2);
			expect(checks()).toEqual([CHECK_INTERVAL_MS, CHECK_INTERVAL_MS]);
			expect(vi.getTimerCount()).toBe(1);
			client.close();
			expect(vi.getTimerCount()).toBe(0);
		} finally {
			client.close();
			timers.mockRestore();
			vi.useRealTimers();
		}
	}, 120_000);
	it("passes the core's own environment and the configured proxy to a registered CLI login", async () => {
		await stopCore();
		const profile = mkdtempSync(join(tmpdir(), "momo-login-env-"));
		const seen = join(profile, "verified");
		await writeFakeBin(
			profile,
			"codex",
			`
			if (!process.argv.includes("login")) process.exit(0);
			await Bun.write(${JSON.stringify(seen)}, JSON.stringify({
				toolchain: process.env.JAVA_HOME === "/fixture/jdk",
				proxy: process.env.HTTPS_PROXY === "http://configured.invalid:8100",
				bypass: process.env.NO_PROXY === ".internal.invalid",
				account: !!process.env.CODEX_HOME && process.env.CODEX_HOME !== ${JSON.stringify(join(profile, "host-codex"))},
				home: process.env.HOME === ${JSON.stringify(profile)},
				hygiene: !process.env.OPENAI_API_KEY && !process.env.MOMO_TEST_CLI_DIRS,
			}));
			process.exit(1);
		`,
		);
		writeFileSync(join(profile, "prefs.json"), JSON.stringify({ proxyUrl: "http://configured.invalid:8100" }));
		vi.stubEnv("MOMO_TEST_CLI_DIRS", profile);
		vi.stubEnv("HOME", profile);
		vi.stubEnv("USERPROFILE", profile);
		vi.stubEnv("CODEX_HOME", join(profile, "host-codex"));
		// The core computes the spawn environment from its own (main's) variables: an rc file's proxy loses to the
		// preference, the person's key never reaches a login. No login shell is probed (`false` answers nothing).
		vi.stubEnv("JAVA_HOME", "/fixture/jdk");
		vi.stubEnv("HTTPS_PROXY", "http://rc.invalid:8000");
		vi.stubEnv("NO_PROXY", ".internal.invalid");
		vi.stubEnv("OPENAI_API_KEY", "fixture");
		vi.stubEnv("SHELL", "/usr/bin/false");
		const rpc = core();
		const previous = rpc.userDataDir;
		rpc.userDataDir = profile;
		const client = new ToolsClient({
			opts: { ...opts, userData: profile },
			asks,
			onState: () => {},
		});
		try {
			client.state();
			await rpc.call("accounts.subscribe", { userData: profile });
			await rpc.call("accounts.addCliStart", {
				backend: { kind: "provider_cli", provider: "codex" },
				label: "Fixture",
				mode: "fresh_login",
			});
			await expect
				.poll(() => (existsSync(seen) ? readFileSync(seen, "utf8") : ""), { timeout: 10_000 })
				.toBe(
					JSON.stringify({ toolchain: true, proxy: true, bypass: true, account: true, home: true, hygiene: true }),
				);
		} finally {
			client.close();
			await stopCore();
			rpc.userDataDir = previous;
			vi.unstubAllEnvs();
			rmSync(profile, { recursive: true, force: true });
		}
	}, 120_000);
});
