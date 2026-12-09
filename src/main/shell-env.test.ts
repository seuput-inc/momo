import * as fs from "node:fs/promises";
import * as os from "node:os";
import { homedir } from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { AutoTitleSettings } from "../../resources/gui-bridge/modes/auto-title-contracts";
import type { AgentBrowser } from "../../resources/gui-bridge/modes/default-browser-contracts";
import type { DelegationMode } from "../../resources/gui-bridge/modes/delegation-contracts";
import type { NextPromptSettings } from "../../resources/gui-bridge/modes/next-prompt-contracts";
import type { UserProfile } from "../../resources/gui-bridge/modes/user-profile-contracts";
import type { AccountRotationMode } from "../shared/account-rotation";
import { core, stopCore } from "./core/process";
import { openInExternalEditor } from "./editor";
import { ompBunDefaults } from "./omp-runtime";
import { SessionProcesses } from "./session-processes";
import { SessionScratch } from "./session-scratch";
import {
	mergeSpawnPath,
	resetLoginShellEnvCache,
	resolveEditorCommand,
	resolveLoginShellEnv,
	shellSpawnEnv,
	spawnPath,
} from "./shell-env";
import { SidecarManager } from "./sidecar";
import { ANSWERS_COMMANDS, RM_TEMP, writeFakeOmp } from "./test-fake-omp";
import { testOmpAccount } from "./test-omp-account";

/** The core starts an omp tab only for a registered account; a test may have restarted the core since. */
const testOmpAccountId = await testOmpAccount();
beforeEach(() => testOmpAccount().then(() => undefined));

/**
 * shell-env contract: GUI-spawned processes must see the user's login-shell
 * environment (PATH for bare-name MCP/CLI tools, rc-exported provider API
 * keys, $VISUAL/$EDITOR), never block a spawn on probe failure, never let
 * rc noise corrupt extraction, and never override an explicitly exported
 * launch env. The probe caches at module scope; resetLoginShellEnvCache
 * re-arms it so each test controls SHELL/HOME. Env is poked directly
 * (save/restore in afterEach) instead of vi.stubEnv so the file passes
 * under both vitest and `bun test`, whose vi-compat lacks stubEnv.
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

/** Login-shell probing is POSIX-only by design; Windows behavior is pinned by the `win32`-injected tests below. */
const itProbes = it.skipIf(process.platform === "win32");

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

beforeEach(() => {
	resetLoginShellEnvCache();
});

afterEach(() => {
	for (const [key, value] of savedEnv) {
		if (value === undefined) delete process.env[key];
		else process.env[key] = value;
	}
	savedEnv.clear();
});

describe("resolveLoginShellEnv", () => {
	itProbes("extracts the env dump between markers even when the rc file prints noise", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "omp-shell-env-"));
		try {
			const fakeShell = await writeFakeShell(
				tempDir,
				envDumpBody({ PATH: "/probed/bin:/usr/bin", VISUAL: "probed-editor", PROBED_ONLY_KEY: "k1" }, true),
			);
			setEnv("SHELL", fakeShell);
			const result = await resolveLoginShellEnv();
			expect(result.path).toBe("/probed/bin:/usr/bin");
			expect(result.editor).toBe("probed-editor");
			expect(result.env.PROBED_ONLY_KEY).toBe("k1");
		} finally {
			await fs.rm(tempDir, { recursive: true, force: true });
		}
	});

	it("degrades to empty fields when the shell probe fails", async () => {
		setEnv("SHELL", path.join(os.tmpdir(), "omp-no-such-shell"));
		await expect(resolveLoginShellEnv()).resolves.toEqual({ env: {}, path: null, editor: null });
	});

	it("never runs the login shell on Windows", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "omp-shell-env-"));
		try {
			setEnv("SHELL", await writeFakeShell(tempDir, envDumpBody({ PATH: "/probed/bin" }, false)));
			await expect(resolveLoginShellEnv("win32")).resolves.toEqual({ env: {}, path: null, editor: null });
		} finally {
			await fs.rm(tempDir, RM_TEMP);
		}
	});
});

describe("mergeSpawnPath", () => {
	const home = "/Users/me";
	const launchd = ["/usr/bin", "/bin", "/usr/sbin", "/sbin"];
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
	const shims = [`${home}/.cache/momo/shims`, `${home}/.local/share/antigravity-cli/bin`];

	it("keeps Momo's shims first, the login shell's order next, and launchd's defaults last, each once", () => {
		const merged = mergeSpawnPath([...shims, ...launchd], login, "darwin");
		expect(merged).toEqual([...shims, ...login]);
		const at = (entry: string) => merged.indexOf(entry);
		expect(at(`${home}/.local/share/mise/shims`)).toBeLessThan(at(`${home}/.local/bin`));
		expect(at(`${home}/.local/bin`)).toBeLessThan(at("/opt/homebrew/bin"));
		expect(at("/opt/homebrew/bin")).toBeLessThan(at("/usr/bin"));
		expect(new Set(merged).size).toBe(merged.length);
	});

	it("keeps launchd's defaults the shell lacks, after its entries, and drops a duplicate's later copy", () => {
		expect(mergeSpawnPath(["/a", "/usr/bin/", "/sbin", "/a"], ["/b", "/a", "/usr/bin"], "darwin")).toEqual([
			"/a",
			"/b",
			"/usr/bin",
			"/usr/bin/",
			"/sbin",
		]);
	});

	it("keeps a terminal launch's own order ahead of the shell's", () => {
		const terminal = ["/custom/bin", "/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"];
		expect(mergeSpawnPath(terminal, login, "darwin")).toEqual([
			"/custom/bin",
			"/opt/homebrew/bin",
			"/usr/local/bin",
			`${home}/.local/share/mise/shims`,
			`${home}/.local/bin`,
			"/opt/homebrew/sbin",
			"/usr/bin",
			"/bin",
			"/usr/sbin",
			"/sbin",
		]);
	});

	it("leaves the inherited PATH first on Windows", () => {
		expect(mergeSpawnPath(["C:\\Windows", "/usr/bin"], ["C:\\Users\\me\\.bun\\bin", "/usr/bin"], "win32")).toEqual([
			"C:\\Windows",
			"/usr/bin",
			"C:\\Users\\me\\.bun\\bin",
		]);
	});
});

describe("spawnPath", () => {
	itProbes("puts the app's inherited entries first, then the probed shell PATH, then launchd's defaults", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "omp-shell-env-"));
		try {
			const fakeShell = await writeFakeShell(tempDir, envDumpBody({ PATH: "/probed/bin:/usr/bin" }, false));
			setEnv("SHELL", fakeShell);
			setEnv("PATH", "/inherited/bin:/usr/bin");
			expect(await spawnPath()).toBe("/inherited/bin:/probed/bin:/usr/bin");
		} finally {
			await fs.rm(tempDir, { recursive: true, force: true });
		}
	});

	// #189: a Finder-launched app inherits launchd's PATH; ahead of the login shell's, /usr/bin/python3 (Apple's
	// 3.9) and /usr/bin/openssl (LibreSSL) shadowed the person's mise and Homebrew installs in every session.
	itProbes("puts a GUI launch's launchd PATH behind the login shell's, Momo's own folders first", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "omp-shell-env-launchd-"));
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
		try {
			setEnv("SHELL", await writeFakeShell(tempDir, envDumpBody({ PATH: login.join(":") }, false)));
			setEnv("PATH", ["/usr/bin", "/bin", "/usr/sbin", "/sbin", managed].join(":"));
			expect((await spawnPath()).split(":")).toEqual([managed, ...login]);
		} finally {
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("falls back to existing well-known user bin dirs when the probe fails", async () => {
		// homedir() differs across runners: node honors the stubbed $HOME
		// (%USERPROFILE% on Windows) while Bun's compat resolves the real home.
		// Stub first, then anchor the assertion on the same homedir() the module
		// calls, and mkdir -p whichever it returns (a no-op when it exists).
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "omp-shell-env-home-"));
		setEnv("SHELL", path.join(os.tmpdir(), "omp-no-such-shell"));
		setEnv("HOME", tempDir);
		setEnv("USERPROFILE", tempDir);
		setEnv("PATH", "/usr/bin");
		const homeBin = path.join(homedir(), ".local", "bin");
		await fs.mkdir(homeBin, { recursive: true });
		try {
			const entries = (await spawnPath()).split(path.delimiter);
			expect(entries).toContain(homeBin);
			if (process.platform === "win32") expect(entries[0]).toBe("/usr/bin");
			// The fallback's user dirs beat launchd's defaults, as the probed PATH does.
			else expect(entries.indexOf(homeBin)).toBeLessThan(entries.indexOf("/usr/bin"));
		} finally {
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	itProbes("takes the newest nvm node by version number, not by text, when the probe fails", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "omp-shell-env-nvm-"));
		setEnv("SHELL", path.join(os.tmpdir(), "omp-no-such-shell"));
		setEnv("HOME", tempDir);
		setEnv("PATH", "/usr/bin");
		try {
			// Bun's compat ignores the stubbed $HOME; never write into a real ~/.nvm.
			if (homedir() !== tempDir) return;
			const nvm = path.join(tempDir, ".nvm", "versions", "node");
			for (const version of ["v9.11.2", "v18.17.0", "v18.9.1", "v10.1.0"]) {
				await fs.mkdir(path.join(nvm, version, "bin"), { recursive: true });
			}
			const entries = (await spawnPath()).split(path.delimiter);
			expect(entries.filter(entry => entry.startsWith(nvm))).toEqual([path.join(nvm, "v18.17.0", "bin")]);
		} finally {
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("appends the Windows per-user tool dirs, never a probed shell PATH, on Windows", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "omp-shell-env-win-"));
		setEnv("SHELL", await writeFakeShell(tempDir, envDumpBody({ PATH: "/probed/bin" }, false)));
		setEnv("HOME", tempDir);
		setEnv("USERPROFILE", tempDir);
		setEnv("LOCALAPPDATA", path.join(tempDir, "Local"));
		setEnv("APPDATA", path.join(tempDir, "Roaming"));
		setEnv("PATH", ["/inherited/bin", "/usr/bin"].join(path.delimiter));
		const bunBin = path.join(homedir(), ".bun", "bin");
		const npmBin = path.join(tempDir, "Roaming", "npm");
		await fs.mkdir(bunBin, { recursive: true });
		await fs.mkdir(npmBin, { recursive: true });
		try {
			const entries = (await spawnPath("win32")).split(path.delimiter);
			expect(entries.slice(0, 2)).toEqual(["/inherited/bin", "/usr/bin"]);
			expect(entries).toContain(bunBin);
			expect(entries).toContain(npmBin);
			// Missing dirs stay off the PATH.
			expect(entries).not.toContain(path.join(tempDir, "Local", "Programs", "bun"));
			expect(entries).not.toContain("/probed/bin");
		} finally {
			await fs.rm(tempDir, RM_TEMP);
		}
	});
});

describe("shellSpawnEnv", () => {
	itProbes("overlays shell-only keys (rc-exported API keys) but never keys the launch env defines", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "omp-shell-env-"));
		try {
			const fakeShell = await writeFakeShell(
				tempDir,
				envDumpBody(
					{
						PATH: "/probed/bin",
						SHELL_ONLY_API_KEY: "from-rc",
						LAUNCH_WINS_KEY: "from-rc",
						HTTPS_PROXY: "http://rc.invalid:8080",
						http_proxy: "http://rc.invalid:8081",
						PWD: "/rc/pwd/must/not/leak",
					},
					false,
				),
			);
			setEnv("SHELL", fakeShell);
			deleteEnv("SHELL_ONLY_API_KEY");
			deleteEnv("HTTPS_PROXY");
			deleteEnv("https_proxy");
			setEnv("HTTP_PROXY", "http://launch.invalid:8082");
			setEnv("LAUNCH_WINS_KEY", "from-launch");
			expect((await shellSpawnEnv()).HTTPS_PROXY).toBeUndefined();
			const overlay = await shellSpawnEnv(process.platform, true);
			expect(overlay.SHELL_ONLY_API_KEY).toBe("from-rc");
			expect(overlay.LAUNCH_WINS_KEY).toBeUndefined();
			expect(overlay.HTTPS_PROXY).toBe("http://rc.invalid:8080");
			expect(overlay.http_proxy).toBeUndefined();
			expect(overlay.PWD).toBeUndefined();
			expect(overlay.PATH.split(path.delimiter)).toContain("/probed/bin");
		} finally {
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("overlays only the merged PATH on Windows", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "omp-shell-env-"));
		try {
			setEnv("SHELL", await writeFakeShell(tempDir, envDumpBody({ SHELL_ONLY_API_KEY: "from-rc" }, false)));
			deleteEnv("SHELL_ONLY_API_KEY");
			const overlay = await shellSpawnEnv("win32");
			expect(Object.keys(overlay)).toEqual(["PATH"]);
			expect(overlay.PATH).toBe(await spawnPath("win32"));
		} finally {
			await fs.rm(tempDir, RM_TEMP);
		}
	});
});

describe("resolveEditorCommand", () => {
	it("prefers process-env $VISUAL over the login-shell editor", async () => {
		setEnv("VISUAL", "explicit-editor");
		await expect(resolveEditorCommand()).resolves.toBe("explicit-editor");
	});

	it("falls back to notepad on Windows", async () => {
		deleteEnv("VISUAL");
		deleteEnv("EDITOR");
		await expect(resolveEditorCommand("win32")).resolves.toBe("notepad");
	});
});

describe("external editor round trip", () => {
	it("uses the configured editor on PATH and releases its private draft on every outcome", async () => {
		const dir = await fs.mkdtemp(path.join(os.tmpdir(), "omp editor & %PATH% ! test-"));
		try {
			const win = process.platform === "win32";
			await stopCore();
			if (win) setEnv("TMP", dir);
			const launcher = path.join(dir, win ? "draft-editor.cmd" : "draft-editor");
			await fs.writeFile(
				launcher,
				win
					? '@"%DRAFT_TEST_NODE%" "%~dp0edit.cjs" %*\r\n'
					: '#!/bin/sh\nexec "$DRAFT_TEST_NODE" "$DRAFT_TEST_DIR/edit.cjs" "$@"\n',
				{ mode: 0o700 },
			);
			await fs.writeFile(
				path.join(dir, "edit.cjs"),
				`const fs = require("node:fs");
const [flag, file] = process.argv.slice(2);
const draft = fs.readFileSync(file, "utf8");
fs.writeFileSync(process.env.DRAFT_TEST_DIR + "/observed", JSON.stringify({flag, file, draft, mode: fs.statSync(require("node:path").dirname(file)).mode & 0o777}));
if (draft === "cancel") process.exit(7);
if (draft === "remove") fs.unlinkSync(file);
else if (draft === "link") { fs.unlinkSync(file); fs.symlinkSync(__filename, file); }
else if (draft === "edit") fs.writeFileSync(file, Buffer.from([0xef, 0xbb, 0xbf, 0x78, 0xff, 0x0a]));
else fs.writeFileSync(file, draft);
`,
			);
			setEnv("DRAFT_TEST_DIR", dir);
			setEnv("DRAFT_TEST_NODE", process.execPath);
			if (win) {
				setEnv("PATH", `${dir}${path.delimiter}${process.env.PATH ?? ""}`);
				setEnv("VISUAL", "draft-editor --wait");
			} else {
				deleteEnv("VISUAL");
				deleteEnv("EDITOR");
				const probed = envDumpBody({ PATH: dir, EDITOR: "draft-editor --wait" }, false);
				setEnv("SHELL", await writeFakeShell(dir, probed));
			}
			for (const [before, after] of [
				["", ""],
				["keep", "keep"],
				["edit", "\uFEFFx\uFFFD"],
				["one\r\n", "one\r"],
				["한글 & %PATH% $(whoami)\n\n", "한글 & %PATH% $(whoami)\n"],
				["cancel", null],
				["remove", null],
			] as const) {
				const edited = openInExternalEditor(before);
				if (before === "remove") await expect(edited).rejects.toThrow(/ENOENT/);
				else await expect(edited).resolves.toEqual({ text: after });
				const observation = JSON.parse(await fs.readFile(path.join(dir, "observed"), "utf8"));
				expect(observation).toMatchObject({ flag: "--wait", draft: before });
				const draftDir = path.dirname(observation.file);
				if (!win) expect(observation.mode).toBe(0o700);
				await expect(fs.stat(draftDir)).rejects.toMatchObject({ code: "ENOENT" });
			}
			if (!win) {
				await expect(openInExternalEditor("link")).rejects.toThrow();
				setEnv("VISUAL", path.join(dir, "missing-editor"));
				await expect(openInExternalEditor("spawn error")).rejects.toThrow(/ENOENT/);
				deleteEnv("VISUAL");
				deleteEnv("EDITOR");
				setEnv("SHELL", path.join(dir, "missing-shell"));
				resetLoginShellEnvCache();
				await expect(openInExternalEditor("unset")).rejects.toThrow(/\[editor_unset\]/);
			}
		} finally {
			await stopCore();
			await fs.rm(dir, RM_TEMP);
		}
	});

	it("requires the receipt, not a path, even when a new core reads the saved draft", async () => {
		const client = core();
		const { result } = await client.call<{ id: { folder: string; token: string }; file: string }>(
			"editor.prepare",
			{},
			{ bin: Buffer.from("saved\n") },
		);
		const dir = path.dirname(result.file);
		const backup = path.join(dir, "user-backup.md");
		try {
			await fs.writeFile(backup, "keep");
			await stopCore();
			for (const id of [
				{ ...result.id, token: result.id.token.replace(/^./, c => (c === "0" ? "1" : "0")) },
				{ ...result.id, folder: `../${result.id.folder}` },
			]) {
				await expect(client.call("editor.finish", { id, read: false })).rejects.toMatchObject({
					code: "invalid_params",
				});
			}
			const answer = await client.call("editor.finish", { id: result.id, read: true });
			expect(new TextDecoder().decode(answer.bin ?? undefined)).toBe("saved");
			await expect(fs.stat(result.file)).rejects.toMatchObject({ code: "ENOENT" });
			expect(await fs.readFile(backup, "utf8")).toBe("keep");
		} finally {
			await client.call("editor.finish", { id: result.id, read: false }).catch(() => {});
			await fs.rm(backup, { force: true });
			await fs.rmdir(dir);
			await stopCore();
		}
	});
});

describe("SidecarManager spawn env", () => {
	it("injects the shellEnv overlay into the spawned process", async () => {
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
			shellEnv: () =>
				Promise.resolve({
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
			shellEnv: async () => ({ PATH: "/usr/bin:/bin" }),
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
			shellEnv: async () => ({ OTEL_SDK_DISABLED: "false" }),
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
			shellEnv: async (): Promise<Record<string, string>> =>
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
				cache: ompBunDefaults().BUN_RUNTIME_TRANSPILER_CACHE_PATH ?? null,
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
			shellEnv: async () => loginEnv,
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
