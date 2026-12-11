/**
 * "Save diagnostic bundle" end to end below Electron: the real local handlers (`dump_session_archive`,
 * `discard_session_archive`) answer a tab's RPC command, a fake bridge writes a real zip the way stock's
 * `dumpSessionArchiveToTmpDir` does, and the service copies it where the save dialog (or the agent) points with
 * Momo's diagnostics text added. Files are real, in a temp directory.
 */
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import type { BrowserWindow } from "electron";
import JSZip from "jszip";
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { redactedDumpMembers } from "../../resources/gui-bridge/session-dump-core";
import { bundleFileName, DIAGNOSTICS_MEMBER, type DiagnosticBundleResult } from "../shared/diagnostic-bundle";
import type { IpcFsReadBinaryResult } from "../shared/ipc-types";
import type { RpcCommand, RpcResponse } from "../shared/rpc-types";
import { CorePort } from "./core/ports";
import { CORE_EXITED, core } from "./core/process";
import {
	type BundleTab,
	type DiagnosticBundleDeps,
	poolTabFor,
	registerDiagnosticBundleIpc,
} from "./diagnostic-bundle";
import { runLocalCommand } from "./local";
import { handlers } from "./local/session-dump";
import type { LocalCommandContext } from "./local/types";
import { prepareShellPolicyFixture, type ShellPolicyFixture, shellPolicyFixture } from "./shell-policy-test-rig";
import type { ClientWindow } from "./web/client-window";
import { IPC_POLICY } from "./web/ipc-policy";
import type { IpcCaller } from "./web/ipc-registry";

const DIAGNOSTICS = "Momo diagnostics\nversion 0.35.1\n";
const NOW = new Date();
const DAY = [
	NOW.getFullYear(),
	String(NOW.getMonth() + 1).padStart(2, "0"),
	String(NOW.getDate()).padStart(2, "0"),
].join("-");

let profile: string;
const roots: string[] = [];
let fixture: ShellPolicyFixture;
beforeAll(prepareShellPolicyFixture, 180_000);
beforeAll(async () => {
	fixture = await shellPolicyFixture();
	profile = await fs.mkdtemp(path.join(os.tmpdir(), "momo-bundle-profile-"));
	await fs.writeFile(
		path.join(profile, "prefs.json"),
		JSON.stringify({ sidebar: { agentHidden: ["/s/hidden.jsonl"] } }),
	);
	await core().call("ipc.start", { policy: IPC_POLICY, userData: profile, windowCreates: true });
});
afterAll(async () => {
	await fixture?.close();
	if (profile) await fs.rm(profile, { recursive: true, force: true });
});

async function tmp(): Promise<string> {
	const root = await fs.mkdtemp(path.join(os.tmpdir(), "omp-bundle-"));
	roots.push(root);
	return root;
}

afterEach(async () => {
	await Promise.all(roots.splice(0).map(root => fs.rm(root, { recursive: true, force: true })));
});

const exists = (file: string) =>
	fs.access(file).then(
		() => true,
		() => false,
	);

async function membersOf(file: string): Promise<Record<string, string>> {
	const zip = await JSZip.loadAsync(await fs.readFile(file));
	const members: Record<string, string> = {};
	for (const name of Object.keys(zip.files)) members[name] = await zip.files[name]!.async("string");
	return members;
}

type Members = Record<string, string | Uint8Array>;

/** A tab's local handlers over a bridge fixture that writes only redacted stock members. */
function fakeTab(options: { messages?: boolean; device?: string; members?: Members }) {
	const commands: RpcCommand[] = [];
	const asked: { anonymized: boolean }[] = [];
	const bridge: LocalCommandContext["bridge"] = {
		connected: true,
		async request<T>(method: string, params?: unknown): Promise<T> {
			if (method !== "session_dump_redacted") throw new Error(`unexpected bridge method ${method}`);
			if (!params || typeof params !== "object" || !("output" in params) || typeof params.output !== "string")
				throw new Error("missing output");
			const anonymized =
				typeof params === "object" && params !== null && "anonymized" in params && params.anonymized === true;
			asked.push({ anonymized });
			if (options.messages === false) return null as T;
			const members: Members =
				options.members ??
				(anonymized
					? { "session.jsonl": '{"type":"session"}\n' }
					: { "session.md": "# transcript\n", "llm-request.json": "{}\n" });
			const { members: clean, dropped } = await redactedDumpMembers(
				Object.keys(members).map(path => ({ path, isDirectory: false })),
				async name => {
					const content = members[name]!;
					return typeof content === "string" ? Buffer.from(content) : content;
				},
			);
			const zip = new JSZip();
			for (const [name, text] of clean) zip.file(name, text, { createFolders: false });
			await fs.writeFile(params.output, await zip.generateAsync({ type: "nodebuffer" }));
			return {
				path: params.output,
				files: [...clean.keys()],
				subagentCount: 0,
				anonymized,
				redacted: true,
				dropped,
			} as T;
		},
	};
	const ctx: LocalCommandContext = {
		cwd: "/repo",
		omp: { bin: "omp", version: "18.12.2", run: async () => ({ code: 0, stdout: "", stderr: "" }) },
		send: async () => {
			throw new Error("stock RPC must not be asked");
		},
		bridge,
	};
	const tab: BundleTab = {
		tabId: "tab-1",
		sidecar: {
			cwd: "/repo",
			...(options.device ? { device: options.device } : {}),
			rpcClient: {
				command: async (command: RpcCommand): Promise<RpcResponse> => {
					commands.push(command);
					const handler = handlers[command.type];
					if (!handler) throw new Error(`no handler ${command.type}`);
					return runLocalCommand(handler, { ...command, id: "1" }, ctx);
				},
			},
		},
	};
	return { tab, commands, asked };
}

const caller = (browserWindow: boolean): IpcCaller => ({
	win: {} as ClientWindow,
	browserWindow: browserWindow ? ({} as BrowserWindow) : null,
	sender: { id: 1, once: () => undefined },
});

interface BundleFixture extends DiagnosticBundleDeps {
	diagnosticsText(): Promise<string>;
	chooseFile(defaultPath: string): Promise<string | null>;
	downloadsDir(): string;
}

/** Exercise the real IPC and live-tab port. Only the shell's UI, redactor and host link are substituted. */
async function saveDiagnosticBundle(
	deps: BundleFixture,
	caller: IpcCaller,
	raw: Record<string, unknown>,
): Promise<DiagnosticBundleResult> {
	const binding = registerDiagnosticBundleIpc(deps, () => caller);
	const diagnostics = new CorePort({
		hostFacts: () => ({ node: "test", paired: { hosts: [], devices: [] }, cutOffCallers: 0 }),
		redact: () => deps.diagnosticsText(),
	});
	const off = core().on("port", (data, _bin, generation) => {
		const { port, ask, method, args } = data as {
			port: number;
			ask: number;
			method: string;
			args: { dialog: boolean; localDate: number[]; title: string; anonymized: boolean };
		};
		if (port !== 0) return;
		async function answer() {
			if (method === "diagnostics.facts")
				return {
					system: {
						appVersion: "test",
						packaged: true,
						electron: "shell",
						chrome: "?",
						platform: "test",
						arch: "test",
						osRelease: "test",
						osVersion: "test",
						language: "en",
					},
					display: { rendering: "hardware", reducedMotion: false },
					logLines: [],
					probeLines: [],
				};
			if (method !== "diagnosticBundle.destination") throw new Error(`unexpected shell request ${method}`);
			const name = await fixture.call<string>("app.diagnosticBundleFileName", args);
			const file = path.join(deps.downloadsDir(), name);
			return args.dialog ? deps.chooseFile(file) : file;
		}
		void answer().then(
			value => core().call("ports.answer", { port, ask, ok: true, value }, { generation }),
			err => core().call("ports.answer", { port, ask, ok: false, message: String(err) }, { generation }),
		);
	});
	try {
		await core().call("diagnostics.ipcPort", { port: diagnostics.id });
		const response = await core().call<{ value: DiagnosticBundleResult }>("ipc.call", {
			caller: { key: "w1", window: 1, connId: null, deviceId: null, nativeWindow: !!caller.browserWindow },
			channel: "sessions:dump-bundle",
			dir: "invoke",
			args: [raw],
		});
		return response.result.value;
	} finally {
		off();
		diagnostics.close();
		binding.close();
	}
}

function setup(options: {
	dumpDir: string;
	messages?: boolean;
	device?: string;
	chosen?: string | null;
	members?: Members;
}) {
	const fake = fakeTab(options);
	const dialogs: string[] = [];
	const remoteReads: string[] = [];
	const deps: BundleFixture = {
		tabFor: (_caller, request) => (request.tabId === "tab-1" ? fake.tab : null),
		diagnosticsText: async () => DIAGNOSTICS,
		readHostFile: async (_tab, file): Promise<IpcFsReadBinaryResult> => {
			remoteReads.push(file);
			const data = await fs.readFile(file);
			return { ok: true, data, mime: "application/zip", size: data.length, truncated: false };
		},
		chooseFile: async defaultPath => {
			dialogs.push(defaultPath);
			return options.chosen ?? null;
		},
		downloadsDir: () => path.join(options.dumpDir, "Downloads"),
	};
	return { ...fake, deps, dialogs, remoteReads };
}

const ok = (result: DiagnosticBundleResult) => {
	if (!result.ok) throw new Error(`expected a saved bundle, got ${JSON.stringify(result)}`);
	return result;
};

describe("saving through the dialog", () => {
	it("writes stock's members plus momo-diagnostics.txt where the person chose and deletes the temp archive", async () => {
		const root = await tmp();
		const target = path.join(root, "chosen.zip");
		const { deps, commands, dialogs } = setup({ dumpDir: root, chosen: target });

		const result = ok(
			await saveDiagnosticBundle(deps, caller(true), { tabId: "tab-1", anonymized: false, title: "Fix login" }),
		);

		expect(result.path).toBe(target);
		expect(result.files).toEqual(["session.md", "llm-request.json", DIAGNOSTICS_MEMBER]);
		expect(await membersOf(target)).toEqual({
			"session.md": "# transcript\n",
			"llm-request.json": "{}\n",
			[DIAGNOSTICS_MEMBER]: DIAGNOSTICS,
		});
		expect(dialogs).toEqual([path.join(root, "Downloads", `omp-dump-Fix-login-${DAY}.zip`)]);
		expect(commands.map(command => command.type)).toEqual(["dump_session_archive", "discard_session_archive"]);
		expect(await fs.readdir(root)).toEqual(["chosen.zip"]);
	});

	it("takes stock's `/dump anon` archive for the anonymized variant and names it -anon", async () => {
		const root = await tmp();
		const target = path.join(root, "anon.zip");
		const { deps, asked, dialogs } = setup({ dumpDir: root, chosen: target });

		const result = ok(await saveDiagnosticBundle(deps, caller(true), { tabId: "tab-1", anonymized: true }));

		expect(asked).toEqual([{ anonymized: true }]);
		expect(result.anonymized).toBe(true);
		expect(Object.keys(await membersOf(target)).sort()).toEqual([DIAGNOSTICS_MEMBER, "session.jsonl"]);
		expect(dialogs).toEqual([path.join(root, "Downloads", `omp-dump-${DAY}-anon.zip`)]);
	});

	it("uses the paired page's filename for the core caller's local date through IPC", async () => {
		const root = await tmp();
		const { deps, dialogs } = setup({ dumpDir: root });
		const letter = "\u{10400}";
		const prefix = "x".repeat(38);
		for (const [title, slug] of [
			[".._Cafe\u0301/\\\u1100\u1161_Ⅷ.²\u{1F600}\u093Eend.__", "Café-가_Ⅷ.²-end"],
			["x\uD800y\uDC00z", "x-y-z"],
			[`${prefix}${letter}z`, `${prefix}${letter}`],
			[`${prefix}x${letter}z`, `${prefix}x`],
			[`${prefix}_${letter}`, prefix],
		] as const) {
			const expected = `omp-dump-${slug}-${DAY}-anon.zip`;
			expect(bundleFileName(title, NOW, true)).toBe(expected);
			const result = await saveDiagnosticBundle(deps, caller(true), { tabId: "tab-1", title, anonymized: true });
			expect(result).toEqual({ ok: false, cancelled: true });
			expect(dialogs.pop()).toBe(path.join(root, "Downloads", expected));
		}
	});

	it("keeps the pinned tab when an older core exits while the save dialog is open", async () => {
		const root = await tmp();
		const { deps, commands } = setup({ dumpDir: root });
		const proc = core();
		const on = proc.on.bind(proc);
		let exited: Parameters<typeof on>[1] | undefined;
		const observer = vi.spyOn(proc, "on").mockImplementation((event, listener) => {
			if (event === CORE_EXITED) exited = listener;
			return on(event, listener);
		});
		try {
			const target = path.join(root, "bundle.zip");
			deps.chooseFile = async () => {
				expect(exited).toBeDefined();
				exited?.(null, null, proc.generation - 1);
				return target;
			};
			expect(ok(await saveDiagnosticBundle(deps, caller(true), { tabId: "tab-1", anonymized: false })).path).toBe(
				target,
			);
			expect(commands.map(command => command.type)).toEqual(["dump_session_archive", "discard_session_archive"]);
		} finally {
			observer.mockRestore();
		}
	});

	it("does nothing when the person cancels the dialog: no dump is made", async () => {
		const root = await tmp();
		const { deps, commands } = setup({ dumpDir: root, chosen: null });

		await expect(saveDiagnosticBundle(deps, caller(true), { tabId: "tab-1", anonymized: false })).resolves.toEqual({
			ok: false,
			cancelled: true,
		});
		expect(commands).toEqual([]);
		expect(await fs.readdir(root)).toEqual([]);
	});

	it("refuses a caller with no window to show the dialog in (a paired page picks a path instead)", async () => {
		const root = await tmp();
		const { deps, commands } = setup({ dumpDir: root, chosen: path.join(root, "x.zip") });

		await expect(
			saveDiagnosticBundle(deps, caller(false), { tabId: "tab-1", anonymized: false }),
		).resolves.toMatchObject({ ok: false, code: "no_window" });
		expect(commands).toEqual([]);
	});
});

describe("a session with nothing to dump", () => {
	it("fails with no_messages, writes no file and leaves no temp archive", async () => {
		const root = await tmp();
		const target = path.join(root, "never.zip");
		const { deps } = setup({ dumpDir: root, messages: false, chosen: target });

		await expect(
			saveDiagnosticBundle(deps, caller(true), { tabId: "tab-1", anonymized: false }),
		).resolves.toMatchObject({ ok: false, code: "no_messages" });
		expect(await fs.readdir(root)).toEqual([]);
	});
});

describe("a failure after stock wrote the archive", () => {
	it("still deletes the temp archive", async () => {
		const root = await tmp();
		const { deps, commands } = setup({ dumpDir: root, chosen: path.join(root, "x.zip") });
		deps.diagnosticsText = async () => {
			throw new Error("log unreadable");
		};

		await expect(
			saveDiagnosticBundle(deps, caller(true), { tabId: "tab-1", anonymized: false }),
		).resolves.toMatchObject({ ok: false, error: "log unreadable" });
		expect(commands.map(command => command.type)).toEqual(["dump_session_archive", "discard_session_archive"]);
		expect(await fs.readdir(root)).toEqual([]);
	});
});

describe("saving for an agent", () => {
	it("writes to the Downloads folder under the default name and never replaces a file there", async () => {
		const root = await tmp();
		const downloads = path.join(root, "Downloads");
		await fs.mkdir(downloads);
		await fs.writeFile(path.join(downloads, `omp-dump-${DAY}-anon.zip`), "a person's file");
		const { deps, dialogs } = setup({ dumpDir: root });

		const result = ok(
			await saveDiagnosticBundle(deps, caller(false), {
				tabId: "tab-1",
				anonymized: true,
				destination: { kind: "downloads" },
				forAgent: true,
			}),
		);

		expect(result.path).toBe(path.join(downloads, `omp-dump-${DAY}-anon (2).zip`));
		expect(await fs.readFile(path.join(downloads, `omp-dump-${DAY}-anon.zip`), "utf8")).toBe("a person's file");
		expect(Object.keys(await membersOf(result.path))).toContain(DIAGNOSTICS_MEMBER);
		expect(dialogs).toEqual([]);
	});

	it("writes to the absolute path it was given, adding .zip", async () => {
		const root = await tmp();
		const { deps } = setup({ dumpDir: root });

		const result = ok(
			await saveDiagnosticBundle(deps, caller(false), {
				tabId: "tab-1",
				anonymized: true,
				destination: { kind: "path", path: path.join(root, "report") },
				forAgent: true,
			}),
		);

		expect(result.path).toBe(path.join(root, "report.zip"));
		expect(await exists(result.path)).toBe(true);
	});

	it("refuses a path that is not absolute", async () => {
		const root = await tmp();
		const { deps, commands } = setup({ dumpDir: root });

		await expect(
			saveDiagnosticBundle(deps, caller(false), {
				tabId: "tab-1",
				anonymized: true,
				destination: { kind: "path", path: "report.zip" },
			}),
		).resolves.toMatchObject({ ok: false, code: "not_absolute_path" });
		expect(commands).toEqual([]);
	});

	it("refuses a session the person hid from agents, before anything is dumped", async () => {
		const root = await tmp();
		const { deps, commands } = setup({ dumpDir: root });

		await expect(
			saveDiagnosticBundle(deps, caller(false), {
				sessionPath: "/s/hidden.jsonl",
				anonymized: true,
				destination: { kind: "downloads" },
				forAgent: true,
			}),
		).resolves.toMatchObject({ ok: false, code: "session_hidden" });
		expect(commands).toEqual([]);
	});
});

describe("naming the tab", () => {
	it("says so when the tab or the session is not open", async () => {
		const root = await tmp();
		const { deps } = setup({ dumpDir: root, chosen: path.join(root, "x.zip") });

		await expect(
			saveDiagnosticBundle(deps, caller(true), { tabId: "gone", anonymized: false }),
		).resolves.toMatchObject({
			ok: false,
			code: "unknown_tab",
		});
		await expect(
			saveDiagnosticBundle(deps, caller(true), { sessionPath: "/s/stored.jsonl", anonymized: false }),
		).resolves.toMatchObject({ ok: false, code: "session_not_open" });
	});

	it("rejects a request that names neither", async () => {
		const root = await tmp();
		const { deps } = setup({ dumpDir: root });
		await expect(saveDiagnosticBundle(deps, caller(true), { anonymized: false })).rejects.toThrow(/invalid_content/);
	});

	it("finds a tab by its id in the caller's window, else by the session file it runs", () => {
		const sidecar = { cwd: "/repo", rpcClient: null };
		const tabFor = poolTabFor({
			tabTarget: (_win: unknown, tabId: string) =>
				tabId === "t1" ? { tabId: "t1", sidecar, device: undefined, winId: 1 } : null,
			sessionOwner: (sessionPath: string, device?: string) =>
				sessionPath === "/s/open.jsonl" && device === "host-1" ? { tabId: "t2", winId: 1 } : null,
			sidecarOf: (tabId: string) => (tabId === "t2" ? { ...sidecar, device: "host-1" } : null),
		} as unknown as Parameters<typeof poolTabFor>[0]);

		expect(tabFor(caller(true), { tabId: "t1", anonymized: false })?.tabId).toBe("t1");
		expect(tabFor(caller(true), { tabId: "t9", anonymized: false })).toBeNull();
		expect(tabFor(caller(true), { sessionPath: "/s/open.jsonl", device: "host-1", anonymized: false })?.tabId).toBe(
			"t2",
		);
		expect(tabFor(caller(true), { sessionPath: "/s/open.jsonl", anonymized: false })).toBeNull();
	});
});

it("overwrites the chosen file through its existing hard link", async () => {
	const root = await tmp();
	const original = path.join(root, "original.zip");
	const chosen = path.join(root, "chosen.zip");
	await fs.writeFile(original, "previous bundle");
	await fs.link(original, chosen);
	const { deps } = setup({ dumpDir: root, chosen });

	ok(await saveDiagnosticBundle(deps, caller(true), { tabId: "tab-1", anonymized: false }));

	expect((await membersOf(original))[DIAGNOSTICS_MEMBER]).toBe(DIAGNOSTICS);
});

describe("a tab on a paired host", () => {
	it("dumps on the host, reads the bytes back over the host file route, writes here and has the host delete its archive", async () => {
		const root = await tmp();
		const target = path.join(root, "from-host.zip");
		const { deps, commands, remoteReads, dialogs } = setup({ dumpDir: root, device: "host-1", chosen: target });

		const result = ok(await saveDiagnosticBundle(deps, caller(true), { tabId: "tab-1", anonymized: false }));

		expect(Object.keys(await membersOf(target)).sort()).toEqual([
			"llm-request.json",
			DIAGNOSTICS_MEMBER,
			"session.md",
		]);
		expect(remoteReads).toEqual([expect.stringMatching(/momo-dump-[\w-]+\.zip$/)]);
		const privateDir = path.dirname(remoteReads[0] ?? "");
		expect(path.basename(privateDir)).toMatch(/^momo-archive-[0-9a-f]{32}$/);
		await expect(fs.access(privateDir)).rejects.toMatchObject({ code: "ENOENT" });
		expect(commands.map(command => command.type)).toEqual(["dump_session_archive", "discard_session_archive"]);
		expect(result.path).toBe(target);
		expect(dialogs).toHaveLength(1);
		expect(await fs.readdir(root)).toEqual(["from-host.zip"]);
	});

	it("keeps the link failure code and discards the archive when the host disconnects during the read", async () => {
		const root = await tmp();
		const { deps, commands } = setup({ dumpDir: root, device: "host-1", chosen: path.join(root, "chosen.zip") });
		deps.readHostFile = async () => {
			throw new Error("[remote_offline] disconnected");
		};
		await expect(
			saveDiagnosticBundle(deps, caller(true), { tabId: "tab-1", anonymized: false }),
		).resolves.toMatchObject({
			ok: false,
			code: "remote_offline",
			error: "[remote_offline] disconnected",
		});
		expect(commands.map(command => command.type)).toEqual(["dump_session_archive", "discard_session_archive"]);
		expect(await fs.readdir(root)).toEqual([]);
	});

	it("refuses a truncated host response even when its prefix parses as a ZIP", async () => {
		const root = await tmp();
		const { deps } = setup({ dumpDir: root, device: "host-1", chosen: path.join(root, "chosen.zip") });
		const data = await new JSZip().file("session.md", "incomplete").generateAsync({ type: "nodebuffer" });
		deps.readHostFile = async () => ({
			ok: true,
			data,
			mime: "application/zip",
			size: data.length + 1,
			truncated: true,
		});

		await expect(
			saveDiagnosticBundle(deps, caller(true), { tabId: "tab-1", anonymized: false }),
		).resolves.toMatchObject({
			ok: false,
			code: "file_too_large",
		});
		expect(await fs.readdir(root)).toEqual([]);
	});

	it("leaves the chosen file alone and discards the host's archive when the bytes are not a ZIP", async () => {
		const root = await tmp();
		const chosen = path.join(root, "chosen.zip");
		await fs.writeFile(chosen, "previous bundle");
		const { deps, commands } = setup({ dumpDir: root, device: "host-1", chosen });
		const data = Buffer.from("not a zip");
		deps.readHostFile = async () => ({
			ok: true,
			data,
			mime: "application/zip",
			size: data.length,
			truncated: false,
		});

		const result = await saveDiagnosticBundle(deps, caller(true), { tabId: "tab-1", anonymized: false });

		expect(result).toMatchObject({ ok: false, error: expect.any(String) });
		expect(commands.map(command => command.type)).toEqual(["dump_session_archive", "discard_session_archive"]);
		expect(await fs.readFile(chosen, "utf8")).toBe("previous bundle");
		expect(await fs.readdir(root)).toEqual(["chosen.zip"]);
	});

	it("reports the host's refusal to send an archive past its cap, and still has the host delete it", async () => {
		const root = await tmp();
		const { deps, commands } = setup({ dumpDir: root, device: "host-1", chosen: path.join(root, "x.zip") });
		deps.readHostFile = async () => ({
			ok: false,
			data: new Uint8Array(0),
			mime: "application/octet-stream",
			size: 12_000_000,
			truncated: false,
			error: "File is 12000000 bytes, over the 11534336-byte cap",
			code: "file_too_large",
		});

		await expect(
			saveDiagnosticBundle(deps, caller(true), { tabId: "tab-1", anonymized: false }),
		).resolves.toMatchObject({ ok: false, code: "file_too_large" });
		expect(commands.map(command => command.type)).toEqual(["dump_session_archive", "discard_session_archive"]);
		expect(await fs.readdir(root)).toEqual([]);
	});

	it("gets every member redacted by the host before it reads a byte, the binary one left out, both variants", async () => {
		const secrets = [
			`ghp_${"a1B2".repeat(9)}`,
			"sk-proj-0123456789abcdefABCDEF",
			"8f14e45fceea167a",
			"jane.doe@example.com",
			"100.101.102.103",
			"192.168.1.23",
			"/Users/janedoe",
			"hunter2-hunter2",
		];
		const line = `use ${secrets[0]} or ${secrets[1]}; Authorization: Bearer ${secrets[2]}; ${secrets[3]} at ${secrets[4]} / ${secrets[5]} in ${secrets[6]}/proj`;
		const members: Members = {
			"session.md": `# Session\n\n${line}\n`,
			"llm-request.json": `${JSON.stringify({ systemPrompt: line, provider: { apiKey: secrets[7] }, messages: [{ content: line }] }, null, 2)}\n`,
			"subagents/Probe/Helper.md": `# Subagent\n${line}\n`,
			"session.jsonl": `${JSON.stringify({ type: "message", text: line, password: secrets[7] })}\n`,
			"capture.bin": new Uint8Array([0xff, 0xfe, 0x00, 0x9c, ...Buffer.from(secrets[0] ?? "")]),
		};
		for (const anonymized of [false, true]) {
			const root = await tmp();
			const target = path.join(root, "bundle.zip");
			const { deps, remoteReads } = setup({ dumpDir: root, device: "host-1", chosen: target, members });
			deps.readHostFile = async (_tab, file) => {
				remoteReads.push(file);
				const data = await fs.readFile(file);
				// What crosses the link is already clean.
				for (const text of Object.values(await membersOf(file)))
					for (const secret of secrets) expect(text).not.toContain(secret);
				return { ok: true, data, mime: "application/zip", size: data.length, truncated: false };
			};

			const result = ok(await saveDiagnosticBundle(deps, caller(true), { tabId: "tab-1", anonymized }));

			const saved = await membersOf(target);
			expect(Object.keys(saved).sort()).toEqual(
				["llm-request.json", DIAGNOSTICS_MEMBER, "session.jsonl", "session.md", "subagents/Probe/Helper.md"].sort(),
			);
			for (const [name, text] of Object.entries(saved))
				for (const secret of secrets) expect(text, `${name} holds ${secret}`).not.toContain(secret);
			expect(JSON.parse(saved["llm-request.json"] ?? "")).toMatchObject({ provider: { apiKey: "<secret>" } });
			expect(JSON.parse(saved["session.jsonl"] ?? "")).toMatchObject({ type: "message", password: "<secret>" });
			expect(result.dropped).toEqual(["capture.bin"]);
			expect(result.files).not.toContain("capture.bin");
			expect(remoteReads).toHaveLength(1);
			expect(await fs.readdir(root)).toEqual(["bundle.zip"]);
		}
	});

	it("refuses an older host's unredacted archive without saving it, and still has the host delete it", async () => {
		const root = await tmp();
		const raw = path.join(root, "omp-dump-raw.zip");
		await fs.writeFile(raw, await new JSZip().file("session.md", "secret").generateAsync({ type: "nodebuffer" }));
		const commands: RpcCommand[] = [];
		const { deps, remoteReads } = setup({ dumpDir: root, device: "host-1", chosen: path.join(root, "x.zip") });
		deps.tabFor = () => ({
			tabId: "tab-1",
			sidecar: {
				cwd: "/repo",
				device: "host-1",
				rpcClient: {
					command: async (command: RpcCommand): Promise<RpcResponse> => {
						commands.push(command);
						if (command.type === "discard_session_archive") await fs.rm(raw);
						const data = { path: raw, files: ["session.md"], subagentCount: 0, anonymized: false };
						return { id: "1", type: "response", command: command.type, success: true, data };
					},
				},
			},
		});

		await expect(
			saveDiagnosticBundle(deps, caller(true), { tabId: "tab-1", anonymized: false }),
		).resolves.toMatchObject({ ok: false, code: "remote_protocol" });
		expect(remoteReads).toEqual([]);
		expect(commands.map(command => command.type)).toEqual(["dump_session_archive", "discard_session_archive"]);
		expect(await fs.readdir(root)).toEqual([]);
	});
});
