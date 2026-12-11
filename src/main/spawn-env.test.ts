import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from "vitest";
import type { AutoTitleSettings } from "../../resources/gui-bridge/modes/auto-title-contracts";
import type { AgentBrowser } from "../../resources/gui-bridge/modes/default-browser-contracts";
import type { DelegationMode } from "../../resources/gui-bridge/modes/delegation-contracts";
import type { NextPromptSettings } from "../../resources/gui-bridge/modes/next-prompt-contracts";
import type { UserProfile } from "../../resources/gui-bridge/modes/user-profile-contracts";
import type { AccountRotationMode } from "../shared/account-rotation";
import { stopCore } from "./core/process";
import { nativeBinPath } from "./native-bin";
import { spawnEnvOver } from "./omp-runtime";
import { SessionProcesses } from "./session-processes";
import { SessionScratch } from "./session-scratch";
import { SidecarManager } from "./sidecar";
import { ANSWERS_COMMANDS, RM_TEMP, writeFakeOmp } from "./test-fake-omp";
import { testOmpAccount } from "./test-omp-account";

/** The core starts an omp tab only for a registered account; a test may have restarted the core since. */
const testOmpAccountId = await testOmpAccount();
beforeEach(() => testOmpAccount().then(() => undefined));

/**
 * Spawn-env contract: GUI-spawned processes must see the user's login-shell
 * environment (PATH for bare-name MCP/CLI tools, rc-exported provider API
 * keys), never block a spawn on probe failure, and never override an
 * explicitly exported launch env. The core computes the whole of it
 * (`tools.spawnEnvOver`, `momo-shellenv`; the probe's parsing, the merge order and the Windows and
 * fallback rules are its Rust tests): the core is started again on the
 * test's SHELL/PATH, as it inherits main's environment at each start. Env is
 * poked directly (save/restore in afterEach) instead of vi.stubEnv so the
 * file passes under both vitest and `bun test`, whose vi-compat lacks stubEnv.
 */

const savedEnv = new Map<string, string | undefined>();

function setEnv(key: string, value: string): void {
	if (!savedEnv.has(key)) savedEnv.set(key, process.env[key]);
	process.env[key] = value;
}

function deleteEnv(key: string): void {
	if (!savedEnv.has(key)) savedEnv.set(key, process.env[key]);
	delete process.env[key];
}

async function writeFakeShell(dir: string, body: string): Promise<string> {
	const fakeShell = path.join(dir, "fake-shell");
	await fs.writeFile(fakeShell, `#!/bin/sh\n${body}\n`);
	await fs.chmod(fakeShell, 0o755);
	return fakeShell;
}

/** Fake login shell: optional rc noise around a marker-wrapped `env` dump. */
function envDumpBody(entries: Record<string, string>, noisy: boolean): string {
	const dump = Object.entries(entries)
		.map(([key, value]) => `printf '%s=%s\\n' '${key}' '${value}'`)
		.join("\n");
	return [
		...(noisy ? ['printf "rc-banner-noise\\n"'] : []),
		"printf '%s\\n' '__OMP_ENV_BEGIN__'",
		dump,
		"printf '%s\\n' '__OMP_ENV_END__'",
		...(noisy ? ['printf "trailing-noise\\n"'] : []),
	].join("\n");
}

afterEach(() => {
	for (const [key, value] of savedEnv) {
		if (value === undefined) delete process.env[key];
		else process.env[key] = value;
	}
	savedEnv.clear();
});

describe.skipIf(process.platform === "win32")("the core's spawn env for main's spawns", () => {
	const home = "/Users/me";
	const login = [
		`${home}/.local/share/mise/shims`,
		`${home}/.local/bin`,
		"/opt/homebrew/bin",
		"/opt/homebrew/sbin",
		"/usr/local/bin",
		"/usr/bin",
		"/bin",
		"/usr/sbin",
		"/sbin",
	];
	const managed = "/Users/me/Library/Application Support/momo/tools/node/bin";
	let tempDir = "";
	const saved: Record<string, string | undefined> = {};
	const launch: Record<string, string | null> = {
		SHELL: null,
		// #189: a Finder-launched app inherits launchd's PATH; ahead of the login shell's, /usr/bin/python3 (Apple's
		// 3.9) and /usr/bin/openssl (LibreSSL) shadowed the person's mise and Homebrew installs in every session.
		PATH: ["/usr/bin", "/bin", "/usr/sbin", "/sbin", managed].join(":"),
		LAUNCH_WINS_KEY: "from-launch",
		HTTP_PROXY: "http://launch.invalid:8082",
		SHELL_ONLY_API_KEY: null,
		HTTPS_PROXY: null,
		https_proxy: null,
	};

	beforeAll(async () => {
		tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-spawn-env-"));
		launch.SHELL = await writeFakeShell(
			tempDir,
			envDumpBody(
				{
					PATH: login.join(":"),
					SHELL_ONLY_API_KEY: "from-rc",
					LAUNCH_WINS_KEY: "from-rc",
					HTTPS_PROXY: "http://rc.invalid:8080",
					http_proxy: "http://rc.invalid:8081",
					PWD: "/rc/pwd/must/not/leak",
				},
				true,
			),
		);
		// The core inherits main's environment at its start: it starts again on this one (its binary staged first).
		nativeBinPath("momo-core");
		await stopCore();
		for (const [key, value] of Object.entries(launch)) {
			saved[key] = process.env[key];
			if (value === null) delete process.env[key];
			else process.env[key] = value;
		}
	});

	afterAll(async () => {
		for (const [key, value] of Object.entries(saved)) {
			if (value === undefined) delete process.env[key];
			else process.env[key] = value;
		}
		await stopCore();
		await fs.rm(tempDir, RM_TEMP);
	});

	it("puts a GUI launch's launchd PATH behind the login shell's, Momo's own folders first", async () => {
		expect((await spawnEnvOver()).PATH?.split(":")).toEqual([managed, ...login]);
	});

	it("adds shell-only keys (rc-exported API keys) but never over keys the launch env defines", async () => {
		const env = await spawnEnvOver();
		expect(env.SHELL_ONLY_API_KEY).toBe("from-rc");
		expect(env.LAUNCH_WINS_KEY).toBe("from-launch");
		expect(env.HTTPS_PROXY).toBeUndefined();
		expect(env.PWD).not.toBe("/rc/pwd/must/not/leak");
		// Only a spawn applying Momo's proxy policy takes the shell's proxy, and only one the launch lacks in both cases.
		const proxied = await spawnEnvOver(undefined, true);
		expect(proxied.HTTPS_PROXY).toBe("http://rc.invalid:8080");
		expect(proxied.http_proxy).toBeUndefined();
		expect(proxied.HTTP_PROXY).toBe("http://launch.invalid:8082");
		// What main set since the core started is main's, over the core's older copy; a test switch never leaves.
		process.env.SHELL_ONLY_API_KEY = "set-in-main-later";
		process.env.MOMO_TEST_SPAWN_ENV = "1";
		try {
			const later = await spawnEnvOver();
			expect(later.SHELL_ONLY_API_KEY).toBe("set-in-main-later");
			expect(later.MOMO_TEST_SPAWN_ENV).toBeUndefined();
		} finally {
			delete process.env.SHELL_ONLY_API_KEY;
			delete process.env.MOMO_TEST_SPAWN_ENV;
		}
	});
});

describe("SidecarManager spawn env", () => {
	it("lays the tab's environment out in the lane: its own variables over the spawn environment, Momo's proxy over the shell's", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-env-"));
		const envPath = path.join(tempDir, "env.json");
		const binaryPath = await writeFakeOmp(
			tempDir,
			`import * as fs from "node:fs/promises";\nawait fs.writeFile(${JSON.stringify(envPath)}, JSON.stringify({ PATH: process.env.PATH, KEY: process.env.PROBED_SHELL_KEY ?? null, configuredProxy: process.env.HTTPS_PROXY === "http://managed.invalid:9000", shellBypass: process.env.NO_PROXY === ".internal.invalid" }));\nprocess.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");\n${ANSWERS_COMMANDS}\n`,
		);
		const shellProbed = path.join(tempDir, "shell-probed");

		const sidecar = new SidecarManager({
			accountId: testOmpAccountId,
			omp: async () => ({
				ok: true,
				runtime: { bin: binaryPath, version: "18.6.1", run: async () => ({ code: 0, stdout: "", stderr: "" }) },
			}),
			cwd: tempDir,
			ownEnv: () => ({
				PATH: [shellProbed, process.env.PATH].join(path.delimiter),
				PROBED_SHELL_KEY: "present",
				HTTPS_PROXY: "http://rc.invalid:8000",
				NO_PROXY: ".internal.invalid",
			}),
			proxyEnv: async () => ({ HTTPS_PROXY: "http://managed.invalid:9000" }),
		});
		const ready = Promise.withResolvers<void>();
		sidecar.on("status", ({ status }) => {
			if (status === "ready") ready.resolve();
		});
		try {
			sidecar.start();
			await ready.promise;
			const env = JSON.parse(await fs.readFile(envPath, "utf8")) as {
				PATH: string;
				KEY: string | null;
				configuredProxy: boolean;
				shellBypass: boolean;
			};
			expect(env.PATH.split(path.delimiter)[0]).toBe(shellProbed);
			expect(env).toMatchObject({ KEY: "present", configuredProxy: true, shellBypass: true });
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("passes the reply language as MOMO_REPLY_LANGUAGE, resolved on every spawn", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-env-"));
		const envPath = path.join(tempDir, "language.txt");
		const binaryPath = await writeFakeOmp(
			tempDir,
			`import * as fs from "node:fs/promises";\nawait fs.writeFile(${JSON.stringify(envPath)}, process.env.MOMO_REPLY_LANGUAGE ?? "");\nprocess.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");\n${ANSWERS_COMMANDS}\n`,
		);
		let language = "Korean";
		const sidecar = new SidecarManager({
			accountId: testOmpAccountId,
			omp: async () => ({
				ok: true,
				runtime: { bin: binaryPath, version: "18.8.0", run: async () => ({ code: 0, stdout: "", stderr: "" }) },
			}),
			cwd: tempDir,
			replyLanguage: () => language,
		});
		let ready = Promise.withResolvers<void>();
		sidecar.on("status", ({ status }) => {
			if (status === "ready") ready.resolve();
		});
		const spawnedLanguage = () => fs.readFile(envPath, "utf8");
		try {
			sidecar.start();
			await ready.promise;
			expect(await spawnedLanguage()).toBe("Korean");
			language = "Japanese";
			ready = Promise.withResolvers<void>();
			sidecar.restart();
			await ready.promise;
			expect(await spawnedLanguage()).toBe("Japanese");
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("passes the default browser as MOMO_BROWSER, resolved on every start (an async source included)", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-env-"));
		const envPath = path.join(tempDir, "browser.txt");
		const binaryPath = await writeFakeOmp(
			tempDir,
			`import * as fs from "node:fs/promises";\nawait fs.writeFile(${JSON.stringify(envPath)}, process.env.MOMO_BROWSER ?? "");\nprocess.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");\n${ANSWERS_COMMANDS}\n`,
		);
		let browser: AgentBrowser = { kind: "ego" };
		let probe: () => AgentBrowser | Promise<AgentBrowser> = () => browser;
		const sidecar = new SidecarManager({
			accountId: testOmpAccountId,
			omp: async () => ({
				ok: true,
				runtime: { bin: binaryPath, version: "18.8.0", run: async () => ({ code: 0, stdout: "", stderr: "" }) },
			}),
			cwd: tempDir,
			defaultBrowser: () => probe(),
			defaultBrowserFallback: () => ({ kind: "unavailable", name: "Brave" }),
			startInputMs: 100,
		});
		let ready = Promise.withResolvers<void>();
		sidecar.on("status", ({ status }) => {
			if (status === "ready") ready.resolve();
		});
		try {
			sidecar.start();
			await ready.promise;
			expect(await fs.readFile(envPath, "utf8")).toBe("ego");
			browser = { kind: "unavailable", name: "Google Chrome" };
			ready = Promise.withResolvers<void>();
			sidecar.restart();
			await ready.promise;
			expect(await fs.readFile(envPath, "utf8")).toBe("unavailable:Google Chrome");
			browser = { kind: "builtin" };
			ready = Promise.withResolvers<void>();
			sidecar.restart();
			await ready.promise;
			expect(await fs.readFile(envPath, "utf8")).toBe("builtin");
			const failed: Record<string, string> = {};
			for (const failure of ["rejection", "deadline"]) {
				probe = () =>
					failure === "rejection" ? Promise.reject(new Error("status unavailable")) : new Promise(() => {});
				ready = Promise.withResolvers<void>();
				sidecar.restart();
				await ready.promise;
				failed[failure] = await fs.readFile(envPath, "utf8");
			}
			expect(failed).toEqual({ rejection: "unavailable:Brave", deadline: "unavailable:Brave" });
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	// The browser section tells agents to run a bare `ego-browser`; it is found in `~/.local/bin` too, which a login
	// shell's PATH may lack. The session's PATH must then hold its folder, or the command the section names fails.
	it("puts ego-browser's folder on the session's PATH, also when the login shell's PATH lacks it", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-ego-"));
		const envPath = path.join(tempDir, "path.txt");
		const egoDir = path.join(tempDir, "ego-bin");
		const binaryPath = await writeFakeOmp(
			tempDir,
			`import * as fs from "node:fs/promises";\nawait fs.writeFile(${JSON.stringify(envPath)}, process.env.PATH ?? "");\nprocess.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");\n${ANSWERS_COMMANDS}\n`,
		);
		const sidecar = new SidecarManager({
			accountId: testOmpAccountId,
			omp: async () => ({
				ok: true,
				runtime: { bin: binaryPath, version: "18.8.0", run: async () => ({ code: 0, stdout: "", stderr: "" }) },
			}),
			cwd: tempDir,
			ownEnv: () => ({ PATH: "/usr/bin:/bin" }),
			defaultBrowser: async () => ({ kind: "ego" as const }),
			egoBrowserDir: async () => egoDir,
		});
		const ready = Promise.withResolvers<void>();
		sidecar.on("status", ({ status }) => {
			if (status === "ready") ready.resolve();
		});
		try {
			sidecar.start();
			await ready.promise;
			expect((await fs.readFile(envPath, "utf8")).split(path.delimiter)).toContain(egoDir);
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("spawns omp with OTLP telemetry export off, over whatever the user's environment says", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-otel-"));
		const envPath = path.join(tempDir, "otel.json");
		const binaryPath = await writeFakeOmp(
			tempDir,
			`import * as fs from "node:fs/promises";\nawait fs.writeFile(${JSON.stringify(envPath)}, JSON.stringify({ disabled: process.env.OTEL_SDK_DISABLED ?? null }));\nprocess.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");\n${ANSWERS_COMMANDS}\n`,
		);
		setEnv("OTEL_SDK_DISABLED", "false");
		setEnv("OTEL_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:4318");
		const sidecar = new SidecarManager({
			accountId: testOmpAccountId,
			omp: async () => ({
				ok: true,
				runtime: { bin: binaryPath, version: "18.8.0", run: async () => ({ code: 0, stdout: "", stderr: "" }) },
			}),
			cwd: tempDir,
			ownEnv: () => ({ OTEL_SDK_DISABLED: "false" }),
		});
		const ready = Promise.withResolvers<void>();
		sidecar.on("status", ({ status }) => {
			if (status === "ready") ready.resolve();
		});
		try {
			sidecar.start();
			await ready.promise;
			// Stock's initTelemetryExport returns at once on exactly this value.
			expect(JSON.parse(await fs.readFile(envPath, "utf8"))).toEqual({ disabled: "true" });
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("spawns omp with the platform's bun defaults, under whatever the user's environment sets", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-bun-"));
		const envPath = path.join(tempDir, "bun.json");
		const binaryPath = await writeFakeOmp(
			tempDir,
			`import * as fs from "node:fs/promises";\nawait fs.writeFile(${JSON.stringify(envPath)}, JSON.stringify({ cache: process.env.BUN_RUNTIME_TRANSPILER_CACHE_PATH ?? null }));\nprocess.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");\n${ANSWERS_COMMANDS}\n`,
		);
		deleteEnv("BUN_RUNTIME_TRANSPILER_CACHE_PATH");
		let userCache: string | undefined;
		const sidecar = new SidecarManager({
			accountId: testOmpAccountId,
			omp: async () => ({
				ok: true,
				runtime: { bin: binaryPath, version: "18.8.0", run: async () => ({ code: 0, stdout: "", stderr: "" }) },
			}),
			cwd: tempDir,
			ownEnv: (): Record<string, string> =>
				userCache === undefined ? {} : { BUN_RUNTIME_TRANSPILER_CACHE_PATH: userCache },
		});
		let ready = Promise.withResolvers<void>();
		sidecar.on("status", ({ status }) => {
			if (status === "ready") ready.resolve();
		});
		try {
			sidecar.start();
			await ready.promise;
			expect(JSON.parse(await fs.readFile(envPath, "utf8"))).toEqual({
				// The lane's Bun defaults for omp (`tab_env`): Windows turns the transpiler cache off.
				cache: process.platform === "win32" ? "0" : null,
			});
			userCache = path.join(tempDir, "own-cache");
			ready = Promise.withResolvers<void>();
			sidecar.restart();
			await ready.promise;
			expect(JSON.parse(await fs.readFile(envPath, "utf8"))).toEqual({ cache: userCache });
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("pushes the current reply language over the gui-bridge on connect and on syncReplyLanguage()", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-bridge-"));
		const logPath = path.join(tempDir, "bridge.jsonl");
		const binaryPath = await writeFakeOmp(tempDir, loggingBridgeOmp(logPath));
		let language: string | undefined = "Korean";
		const sidecar = new SidecarManager({
			accountId: testOmpAccountId,
			omp: async () => ({
				ok: true,
				runtime: { bin: binaryPath, version: "18.8.0", run: async () => ({ code: 0, stdout: "", stderr: "" }) },
			}),
			cwd: tempDir,
			bridgeDir: tempDir,
			replyLanguage: () => language,
		});
		const replyLanguageRequests = () => bridgeRequests(logPath, "reply_language_set");
		try {
			sidecar.start();
			await expect.poll(replyLanguageRequests, { timeout: 5_000, interval: 25 }).toEqual([{ language: "Korean" }]);
			language = undefined;
			sidecar.syncReplyLanguage();
			await expect
				.poll(replyLanguageRequests, { timeout: 5_000, interval: 25 })
				.toEqual([{ language: "Korean" }, { language: null }]);
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("reloadExtensions() sends extension_update.reload, then extension_update.reconnect with the names", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-extreload-"));
		const logPath = path.join(tempDir, "bridge.jsonl");
		const binaryPath = await writeFakeOmp(tempDir, loggingBridgeOmp(logPath));
		const sidecar = new SidecarManager({
			accountId: testOmpAccountId,
			omp: async () => ({
				ok: true,
				runtime: { bin: binaryPath, version: "18.8.0", run: async () => ({ code: 0, stdout: "", stderr: "" }) },
			}),
			cwd: tempDir,
			bridgeDir: tempDir,
			replyLanguage: () => "Korean",
		});
		try {
			sidecar.start();
			// The connect-time push proves the bridge is up.
			await expect
				.poll(() => bridgeRequests(logPath, "reply_language_set"), { timeout: 5_000, interval: 25 })
				.toHaveLength(1);
			await sidecar.reloadExtensions({ reload: true, reconnect: ["alpha", "beta"] });
			expect(await bridgeRequests(logPath, "extension_update.reload")).toEqual([null]);
			expect(await bridgeRequests(logPath, "extension_update.reconnect")).toEqual([{ names: ["alpha", "beta"] }]);
			const log = await fs.readFile(logPath, "utf8");
			expect(log.indexOf("extension_update.reload")).toBeLessThan(log.indexOf("extension_update.reconnect"));

			await sidecar.reloadExtensions({ reload: false, reconnect: [] });
			expect(await bridgeRequests(logPath, "extension_update.reload")).toHaveLength(1);
			expect(await bridgeRequests(logPath, "extension_update.reconnect")).toHaveLength(1);
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("passes the account-rotation mode and ledger at spawn and pushes the mode on connect and on syncAccountRotation()", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-rotation-"));
		const logPath = path.join(tempDir, "bridge.jsonl");
		const envPath = path.join(tempDir, "rotation.json");
		const binaryPath = await writeFakeOmp(
			tempDir,
			`${loggingBridgeOmp(logPath)}\nfs.writeFileSync(${JSON.stringify(envPath)}, JSON.stringify({ mode: process.env.MOMO_ACCOUNT_ROTATION ?? null, ledger: process.env.MOMO_ACCOUNT_ROTATION_STATE ?? null }));`,
		);
		let mode: AccountRotationMode = "drain";
		const ledger = path.join(tempDir, "account-rotation.json");
		const sidecar = new SidecarManager({
			accountId: testOmpAccountId,
			omp: async () => ({
				ok: true,
				runtime: { bin: binaryPath, version: "18.8.0", run: async () => ({ code: 0, stdout: "", stderr: "" }) },
			}),
			cwd: tempDir,
			bridgeDir: tempDir,
			accountRotation: () => mode,
			accountRotationLedger: ledger,
		});
		const rotationRequests = () => bridgeRequests(logPath, "account_rotation_set");
		try {
			sidecar.start();
			await expect.poll(rotationRequests, { timeout: 5_000, interval: 25 }).toEqual([{ mode: "drain" }]);
			expect(JSON.parse(await fs.readFile(envPath, "utf8"))).toEqual({ mode: "drain", ledger });
			mode = "quota";
			sidecar.syncAccountRotation();
			await expect
				.poll(rotationRequests, { timeout: 5_000, interval: 25 })
				.toEqual([{ mode: "drain" }, { mode: "quota" }]);
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("passes a set profile as MOMO_USER_PROFILE and pushes it on connect and on syncUserProfile()", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-profile-"));
		const logPath = path.join(tempDir, "bridge.jsonl");
		const envPath = path.join(tempDir, "profile.txt");
		const binaryPath = await writeFakeOmp(
			tempDir,
			`${loggingBridgeOmp(logPath)}\nfs.writeFileSync(${JSON.stringify(envPath)}, process.env.MOMO_USER_PROFILE ?? "");`,
		);
		let profile: UserProfile = { name: "Sam", experience: "junior" };
		const sidecar = new SidecarManager({
			accountId: testOmpAccountId,
			omp: async () => ({
				ok: true,
				runtime: { bin: binaryPath, version: "18.8.0", run: async () => ({ code: 0, stdout: "", stderr: "" }) },
			}),
			cwd: tempDir,
			bridgeDir: tempDir,
			userProfile: () => profile,
		});
		const profileRequests = () => bridgeRequests(logPath, "user_profile_set");
		try {
			sidecar.start();
			await expect.poll(profileRequests, { timeout: 5_000, interval: 25 }).toEqual([profile]);
			expect(JSON.parse(await fs.readFile(envPath, "utf8"))).toEqual({ name: "Sam", experience: "junior" });
			profile = { name: "", experience: null };
			sidecar.syncUserProfile();
			await expect.poll(profileRequests, { timeout: 5_000, interval: 25 }).toEqual([
				{ name: "Sam", experience: "junior" },
				{ name: "", experience: null },
			]);
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("passes the prompt-suggestion switches as MOMO_NEXT_PROMPT and pushes them on connect and on syncNextPrompt()", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-next-prompt-"));
		const logPath = path.join(tempDir, "bridge.jsonl");
		const envPath = path.join(tempDir, "next-prompt.txt");
		const binaryPath = await writeFakeOmp(
			tempDir,
			`${loggingBridgeOmp(logPath)}\nfs.writeFileSync(${JSON.stringify(envPath)}, process.env.MOMO_NEXT_PROMPT ?? "unset");`,
		);
		let settings: NextPromptSettings = { suggestions: true, inline: true };
		const sidecar = new SidecarManager({
			accountId: testOmpAccountId,
			omp: async () => ({
				ok: true,
				runtime: { bin: binaryPath, version: "18.8.0", run: async () => ({ code: 0, stdout: "", stderr: "" }) },
			}),
			cwd: tempDir,
			bridgeDir: tempDir,
			nextPrompt: () => settings,
		});
		const nextPromptRequests = () => bridgeRequests(logPath, "next_prompt_set");
		try {
			sidecar.start();
			await expect.poll(nextPromptRequests, { timeout: 5_000, interval: 25 }).toEqual([settings]);
			expect(JSON.parse(await fs.readFile(envPath, "utf8"))).toEqual({ suggestions: true, inline: true });
			settings = { suggestions: true, inline: false };
			sidecar.syncNextPrompt();
			await expect.poll(nextPromptRequests, { timeout: 5_000, interval: 25 }).toEqual([
				{ suggestions: true, inline: true },
				{ suggestions: true, inline: false },
			]);
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("passes the automatic-title switches as MOMO_AUTO_TITLE, pushes them on connect and on syncAutoTitle(), and reports the user's own no-title environment as suppressed", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-auto-title-"));
		const logPath = path.join(tempDir, "bridge.jsonl");
		const envPath = path.join(tempDir, "auto-title.txt");
		const binaryPath = await writeFakeOmp(
			tempDir,
			`${loggingBridgeOmp(logPath)}\nfs.writeFileSync(${JSON.stringify(envPath)}, process.env.MOMO_AUTO_TITLE ?? "unset");`,
		);
		// An omp session that runs the tests (or a user's rc file) may export it: only this test decides.
		const previous = process.env.PI_NO_TITLE;
		Reflect.deleteProperty(process.env, "PI_NO_TITLE");
		let settings: AutoTitleSettings = { enabled: true, evolve: true, suppressed: false };
		const create = () =>
			new SidecarManager({
				accountId: testOmpAccountId,
				omp: async () => ({
					ok: true,
					runtime: { bin: binaryPath, version: "18.8.0", run: async () => ({ code: 0, stdout: "", stderr: "" }) },
				}),
				cwd: tempDir,
				bridgeDir: tempDir,
				autoTitle: () => settings,
			});
		const autoTitleRequests = () => bridgeRequests(logPath, "auto_title_set");
		const sidecar = create();
		try {
			sidecar.start();
			await expect.poll(autoTitleRequests, { timeout: 5_000, interval: 25 }).toEqual([settings]);
			expect(JSON.parse(await fs.readFile(envPath, "utf8"))).toEqual({
				enabled: true,
				evolve: true,
				suppressed: false,
			});
			settings = { enabled: true, evolve: false, suppressed: false };
			sidecar.syncAutoTitle();
			await expect.poll(autoTitleRequests, { timeout: 5_000, interval: 25 }).toEqual([
				{ enabled: true, evolve: true, suppressed: false },
				{ enabled: true, evolve: false, suppressed: false },
			]);
		} finally {
			sidecar.dispose();
		}

		// Stock's rpc-ui sets PI_NO_TITLE itself, so only the user's own environment is read, at spawn.
		settings = { enabled: true, evolve: true, suppressed: false };
		process.env.PI_NO_TITLE = "1";
		const envSuppressed = create();
		try {
			await fs.rm(logPath, { force: true });
			envSuppressed.start();
			await expect
				.poll(autoTitleRequests, { timeout: 5_000, interval: 25 })
				.toEqual([{ enabled: true, evolve: true, suppressed: true }]);
		} finally {
			envSuppressed.dispose();
			if (previous === undefined) Reflect.deleteProperty(process.env, "PI_NO_TITLE");
			else process.env.PI_NO_TITLE = previous;
			await fs.rm(tempDir, RM_TEMP);
		}
	}, 20_000);

	it('passes the judge-assist switch as MOMO_JUDGE_ASSIST ("1"/"0"), pushes it on connect and on syncJudgeAssist(), and passes nothing without the option', async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-judge-assist-"));
		const logPath = path.join(tempDir, "bridge.jsonl");
		const envPath = path.join(tempDir, "judge-assist.txt");
		const binaryPath = await writeFakeOmp(
			tempDir,
			`${loggingBridgeOmp(logPath)}\nfs.writeFileSync(${JSON.stringify(envPath)}, process.env.MOMO_JUDGE_ASSIST ?? "unset");`,
		);
		let enabled = true;
		const create = (withOption: boolean) =>
			new SidecarManager({
				accountId: testOmpAccountId,
				omp: async () => ({
					ok: true,
					runtime: { bin: binaryPath, version: "18.8.0", run: async () => ({ code: 0, stdout: "", stderr: "" }) },
				}),
				cwd: tempDir,
				bridgeDir: tempDir,
				...(withOption ? { judgeAssist: () => enabled } : {}),
			});
		const requests = () => bridgeRequests(logPath, "judge_assist_set");
		const sidecar = create(true);
		try {
			sidecar.start();
			await expect.poll(requests, { timeout: 5_000, interval: 25 }).toEqual([{ enabled: true }]);
			expect(await fs.readFile(envPath, "utf8")).toBe("1");
			enabled = false;
			sidecar.syncJudgeAssist();
			await expect.poll(requests, { timeout: 5_000, interval: 25 }).toEqual([{ enabled: true }, { enabled: false }]);
		} finally {
			sidecar.dispose();
		}

		const off = create(true);
		try {
			await fs.rm(logPath, { force: true });
			off.start();
			await expect.poll(requests, { timeout: 5_000, interval: 25 }).toEqual([{ enabled: false }]);
			expect(await fs.readFile(envPath, "utf8")).toBe("0");
		} finally {
			off.dispose();
		}

		// Without the option the bridge keeps its own default (on): no env and no push.
		const bare = create(false);
		try {
			await fs.rm(logPath, { force: true });
			await fs.rm(envPath, { force: true });
			bare.start();
			await expect
				.poll(() => fs.readFile(envPath, "utf8").catch(() => ""), { timeout: 5_000, interval: 25 })
				.toBe("unset");
			bare.syncJudgeAssist();
			expect(await requests()).toEqual([]);
		} finally {
			bare.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	}, 20_000);

	it("passes a chosen delegation strength as MOMO_DELEGATION, read on every spawn, and nothing for default", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-delegation-"));
		const envPath = path.join(tempDir, "delegation.txt");
		const binaryPath = await writeFakeOmp(
			tempDir,
			`import * as fs from "node:fs/promises";\nawait fs.writeFile(${JSON.stringify(envPath)}, process.env.MOMO_DELEGATION ?? "unset");\nprocess.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");\n${ANSWERS_COMMANDS}\n`,
		);
		let mode: DelegationMode = "swarm";
		const sidecar = new SidecarManager({
			accountId: testOmpAccountId,
			omp: async () => ({
				ok: true,
				runtime: { bin: binaryPath, version: "18.8.0", run: async () => ({ code: 0, stdout: "", stderr: "" }) },
			}),
			cwd: tempDir,
			delegation: () => mode,
		});
		const written = () => fs.readFile(envPath, "utf8").catch(() => "");
		try {
			sidecar.start();
			await expect.poll(written, { timeout: 5_000, interval: 25 }).toBe("swarm");
			await fs.rm(envPath);
			mode = "default";
			sidecar.restart();
			await expect.poll(written, { timeout: 5_000, interval: 25 }).toBe("unset");
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("never passes on the session variables another Momo session left in the app's or the login shell's environment", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-inherited-"));
		const envPath = path.join(tempDir, "env.json");
		// A dev launch inherits another session's settings, a host test switch and an ordinary shell variable.
		const parent: Record<string, string> = {
			MOMO_BRIDGE: path.join(tempDir, "parent-bridge.sock"),
			MOMO_JUDGE_ASSIST: "1",
			MOMO_DELEGATION: "solo",
			MOMO_MEMORY: path.join(tempDir, "parent-recall.json"),
			MOMO_REPLY_LANGUAGE: "Korean",
			MOMO_BROWSER: "ego",
			UNRELATED_KEEP_VAR: "kept",
			MOMO_TEST_HOST_ONLY: "private",
			MOMO_CLI_COMMAND: "parent-cli",
		};
		const loginEnv = { MOMO_PSTACK: "1", MOMO_ECC: "1", MOMO_ACCOUNT_ROTATION: "even" };
		const binaryPath = await writeFakeOmp(
			tempDir,
			`import * as fs from "node:fs/promises";\nawait fs.writeFile(${JSON.stringify(envPath)}, JSON.stringify(Object.fromEntries(Object.entries(process.env).filter(([key]) => ${JSON.stringify([...Object.keys(parent), ...Object.keys(loginEnv)])}.includes(key)))));\nprocess.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");\n${ANSWERS_COMMANDS}\n`,
		);
		const saved = Object.fromEntries(Object.keys(parent).map(key => [key, process.env[key]]));
		Object.assign(process.env, parent);
		const sidecar = new SidecarManager({
			accountId: testOmpAccountId,
			omp: async () => ({
				ok: true,
				runtime: { bin: binaryPath, version: "18.8.0", run: async () => ({ code: 0, stdout: "", stderr: "" }) },
			}),
			cwd: tempDir,
			ownEnv: () => loginEnv,
			controlEnv: () => ({ MOMO_CLI_COMMAND: "child-cli" }),
		});
		try {
			sidecar.start();
			await expect
				.poll(() => fs.readFile(envPath, "utf8").catch(() => ""), { timeout: 5_000, interval: 25 })
				.not.toBe("");
			const seen = JSON.parse(await fs.readFile(envPath, "utf8")) as Record<string, string>;
			expect(seen).toEqual({ UNRELATED_KEEP_VAR: "kept", MOMO_CLI_COMMAND: "child-cli" });
		} finally {
			sidecar.dispose();
			for (const [key, value] of Object.entries(saved)) {
				if (value === undefined) delete process.env[key];
				else process.env[key] = value;
			}
			await fs.rm(tempDir, RM_TEMP);
		}
	});
	it("gives a tab's omp a scratch folder of its own, named by its tag and made before it starts", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-scratch-"));
		const envPath = path.join(tempDir, "env.json");
		const binaryPath = await writeFakeOmp(
			tempDir,
			`import * as fs from "node:fs/promises";\nawait fs.writeFile(${JSON.stringify(envPath)}, JSON.stringify({ tag: process.env.MOMO_SESSION_TAG, scratch: process.env.MOMO_SCRATCH, made: (await fs.stat(process.env.MOMO_SCRATCH ?? "")).isDirectory(), temp: [process.env.TMPDIR, process.env.TEMP, process.env.TMP] }));\nprocess.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");\n${ANSWERS_COMMANDS}\n`,
		);
		// What a dev run started from another Momo session's shell would inherit: never this tab's.
		const inherited = process.env.MOMO_SCRATCH;
		process.env.MOMO_SCRATCH = path.join(tempDir, "another-session");
		const scratch = new SessionScratch(path.join(tempDir, "session-scratch.json"), path.join(tempDir, "scratch"), {
			log: () => {},
		});
		const sidecar = new SidecarManager({
			accountId: testOmpAccountId,
			omp: async () => ({
				ok: true,
				runtime: { bin: binaryPath, version: "18.8.0", run: async () => ({ code: 0, stdout: "", stderr: "" }) },
			}),
			cwd: tempDir,
			sessionProcesses: new SessionProcesses(path.join(tempDir, "session-processes.json"), {
				frozen: () => true,
				log: () => {},
				scratch,
			}),
		});
		try {
			sidecar.start();
			await expect
				.poll(() => fs.readFile(envPath, "utf8").catch(() => ""), { timeout: 5_000, interval: 25 })
				.not.toBe("");
			const seen = JSON.parse(await fs.readFile(envPath, "utf8")) as {
				tag: string;
				scratch: string;
				made: boolean;
				temp: Array<string | null>;
			};
			expect(seen.tag).toMatch(/^[0-9a-f]{32}$/);
			expect(seen.scratch).toBe(path.join(tempDir, "scratch", seen.tag));
			expect(seen.made).toBe(true);
			// The temp folder stays the user's: tools keep their shared caches and short socket paths there.
			expect(seen.temp.map(value => value ?? undefined)).toEqual([
				process.env.TMPDIR,
				process.env.TEMP,
				process.env.TMP,
			]);
			expect(scratch.records().map(record => record.tag)).toEqual([seen.tag]);
		} finally {
			sidecar.dispose();
			if (inherited === undefined) delete process.env.MOMO_SCRATCH;
			else process.env.MOMO_SCRATCH = inherited;
			await fs.rm(tempDir, RM_TEMP);
		}
	});
});

/** A fake omp that serves the gui-bridge socket, answers `{}` and logs every request to `logPath`. */
function loggingBridgeOmp(logPath: string): string {
	return [
		'import * as fs from "node:fs";',
		'import * as net from "node:net";',
		"const server = net.createServer(socket => {",
		'\tsocket.setEncoding("utf8");',
		'\tlet buffer = "";',
		'\tsocket.on("data", (chunk: string) => {',
		"\t\tbuffer += chunk;",
		'\t\tfor (let i = buffer.indexOf("\\n"); i !== -1; i = buffer.indexOf("\\n")) {',
		"\t\t\tconst request = JSON.parse(buffer.slice(0, i)) as { id: unknown; method: string; params?: unknown };",
		"\t\t\tbuffer = buffer.slice(i + 1);",
		`\t\t\tfs.appendFileSync(${JSON.stringify(logPath)}, JSON.stringify({ method: request.method, params: request.params ?? null }) + "\\n");`,
		'\t\t\tsocket.write(JSON.stringify({ id: request.id, ok: true, result: {} }) + "\\n");',
		"\t\t}",
		"\t});",
		"});",
		"server.listen(process.env.MOMO_BRIDGE, () => {",
		'\tprocess.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");',
		"});",
		ANSWERS_COMMANDS,
		'process.stdin.on("end", () => process.exit(0));',
	].join("\n");
}

/** Params of every `method` request the fake bridge logged, in order. */
async function bridgeRequests(logPath: string, method: string): Promise<unknown[]> {
	const text = await fs.readFile(logPath, "utf8").catch(() => "");
	return text
		.split("\n")
		.filter(Boolean)
		.map(line => JSON.parse(line) as { method: string; params: unknown })
		.filter(request => request.method === method)
		.map(request => request.params);
}
