/**
 * The page router against the real core (`router.rs` through its test entry, `ws-router-test-rig.ts`): the hello,
 * call dispatch and its policy and grant checks, error shaping, the quota on model commands, event batching and
 * merging, presence, the limits and the heartbeat. The core's timers and clock are the test's.
 */
import { randomUUID } from "node:crypto";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { BOT_CONNECTORS_COMMAND } from "../../shared/bot-connector-channels";
import { BOTS_COMMAND, BOTS_STATE, ITEMS_V2_CHANGED, ITEMS_V2_QUERY } from "../../shared/bots";
import { IPC_COMMANDS, IPC_EVENTS } from "../../shared/ipc-types";
import { WEB_DEVICES_CHANGED, WEB_DEVICES_LIST, WEB_PAIRING_REQUEST } from "../../shared/mobile-web";
import { type AgentSessionEvent, modelNotStarted } from "../../shared/rpc-types";
import { SCHEDULES_COMMAND, SCHEDULES_STATE } from "../../shared/schedule-channels";
import { SIDEBAR_PROJECTS_COMMAND, SIDEBAR_PROJECTS_STATE } from "../../shared/sidebar-projects";
import {
	WEB_PERMISSIONS,
	WEB_PROTOCOL_VERSION,
	type WebPermission,
	type WebServerFrame,
} from "../../shared/web-protocol";
import { connectorCommand } from "../connector-accounts";
import { core } from "../core/process";
import { PeerQuota } from "../remote/peer-quota";
import { BlobStore } from "./blobs";
import type { WebDevice } from "./devices-store";
import { IPC_POLICY, type IpcChannel } from "./ipc-policy";
import type { IpcCaller } from "./ipc-registry";
import { PAGE_IMAGE_MIN_CHARS } from "./page-images";
import { seededDevice, writeWebDevices } from "./test-web-devices";
import { WebClientWindow, WebWindows } from "./web-client-window";
import { CLOSE_REVOKED, convertsForModel, type WebChannelTable, type WsRouter } from "./ws-router";
import { type TestConnection, TestRouterHost } from "./ws-router-test-rig";

/** The core router's numbers, as a page sees them (`router.rs`). */
const EVENT_BATCH_MS = 75;
const HEARTBEAT_MS = 20_000;
const HEARTBEAT_MAX_MISSES = 3;
const MAX_CONNECTIONS_PER_DEVICE = 4;
const MAX_FRAME_BYTES = 1024 * 1024;
const MESSAGE_BURST = 400;
const RESUME_WINDOW_MS = 10 * 60_000;
const CLOSE_POLICY = 1008;
const CLOSE_TOO_BIG = 1009;
const CLOSE_RATE_LIMITED = 4429;

const device = (deviceId: string, grants: readonly WebPermission[] = WEB_PERMISSIONS): WebDevice => ({
	deviceId,
	name: "Phone",
	userAgent: "UA",
	tailscaleLogin: null,
	secretSha256: "0".repeat(64),
	publicKeyJwk: null,
	grants: [...grants],
	uiPrefs: {},
	createdAt: 0,
});

interface RigOptions {
	deviceId?: string;
	grants?: readonly WebPermission[];
	webChannels?: WebChannelTable;
	reserve?: PeerQuota["reserve"];
}

async function rig(options: RigOptions = {}) {
	const pairedId = options.deviceId ?? "dev1";
	let current: WebDevice | undefined = device(pairedId, options.grants);
	const callers: { channel: string; caller: IpcCaller; args: readonly unknown[] }[] = [];
	const invoke = vi.fn(async (channel: string, caller: IpcCaller, args: readonly unknown[]): Promise<unknown> => {
		callers.push({ channel, caller, args });
		return { echoed: channel };
	});
	const send = vi.fn((channel: string, caller: IpcCaller, args: readonly unknown[]) => {
		callers.push({ channel, caller, args });
	});
	const refund = vi.fn();
	const quota = {
		reserve: vi.fn<PeerQuota["reserve"]>(options.reserve ?? (() => ({ ok: true, refund }))),
		record: vi.fn(),
	};
	const userData = `private:${randomUUID()}`;
	const blobs = new BlobStore({ userData });
	/** This device's uploads by host path; `take` hands one over once. */
	const uploaded = new Map<string, Buffer>();
	const uploads = {
		take: vi.fn(async (deviceId: string, file: string) => {
			const bytes = deviceId === pairedId ? uploaded.get(file) : undefined;
			if (!bytes) throw new Error("no such upload");
			uploaded.delete(file);
			return bytes;
		}),
	};
	/** Stock's conversion, faked: the picture comes back as a JPEG. */
	const toModelImage = vi.fn(async (image: { data: string; mimeType: string }) => ({
		type: "image" as const,
		data: `jpeg:${image.data}`,
		mimeType: "image/jpeg",
	}));
	const resyncs: string[] = [];
	/** The devices whose Files-edit report the core recorded, in the order main heard (`web.fileEdits`). */
	const fileEditReports: string[] = [];
	let routerRef: WsRouter | null = null;
	const windows = new WebWindows(
		(id, channel, payload) => routerRef?.deliver(id, channel, payload),
		(win, alive) => routerRef?.noteWindow(win, alive),
	);
	const host = await TestRouterHost.open(
		{
			registry: { invoke, send },
			devices: { get: id => (id === current?.deviceId ? current : undefined) },
			windows,
			quota,
			webChannels: options.webChannels ?? {},
			features: () => ({ push: false, preview: false, upload: true, passkey: false }),
			activeTab: () => "tab-active",
			blobs,
			uploads,
			toModelImage,
			onResync: deviceId => resyncs.push(deviceId),
			onFileEditReport: deviceId => fileEditReports.push(deviceId),
		},
		{ blobUserData: userData },
	);
	const router = host.router;
	routerRef = router;
	await host.device(pairedId, current.grants);
	const connection = await host.attach(pairedId);
	if (!connection) throw new Error("attach failed");
	const socket = connection.socket;
	const frame = (value: Record<string, unknown>): Promise<void> =>
		connection.receive(JSON.stringify(value.t === "inv" ? { requestId: randomUUID(), ...value } : value));
	/** What the calls made so far answered: main's handlers ran, the core wrote their answers. */
	const settle = async (): Promise<void> => {
		for (let i = 0; i < 5; i++) await Promise.resolve();
		await host.sync();
	};
	return {
		host,
		router,
		connection,
		socket,
		clock: host.clock,
		invoke,
		send,
		quota,
		refund,
		callers,
		windows,
		blobs,
		userData,
		uploaded,
		uploads,
		toModelImage,
		frame,
		settle,
		resyncs,
		fileEditReports,
		revoke: async () => {
			current = undefined;
			await host.device(pairedId, null);
		},
	};
}

type Rig = Awaited<ReturnType<typeof rig>>;

const text = (
	delta: string,
	extra: Partial<Extract<AgentSessionEvent, { type: "message_update" }>> = {},
): AgentSessionEvent => ({
	type: "message_update",
	messageId: "m1",
	message: { role: "assistant", timestamp: 7 },
	assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta },
	...extra,
});

describe("hello and calls", () => {
	it("sends hello first with the protocol, the connection id, the host's features and the device's grants", async () => {
		const { socket, connection } = await rig({ grants: ["workspace", "device-self"] });
		expect(socket.sent[0]).toEqual({
			t: "hello",
			protocol: WEB_PROTOCOL_VERSION,
			minClient: WEB_PROTOCOL_VERSION,
			connId: connection.connId,
			resumed: false,
			features: { push: false, preview: false, upload: true, passkey: false },
			grants: ["workspace", "device-self"],
		});
	});

	it("runs an inv through the registry as the device's virtual window and answers with a res", async () => {
		const { frame, settle, socket, callers, windows } = await rig();
		await frame({ t: "inv", id: 7, ch: IPC_COMMANDS.SESSIONS_LIST, a: [{ scope: "global" }] });
		await settle();
		expect(socket.frames("res")).toEqual([{ t: "res", id: 7, ok: true, v: { echoed: IPC_COMMANDS.SESSIONS_LIST } }]);
		const call = callers[0];
		expect(call?.args).toEqual([{ scope: "global" }]);
		expect(call?.caller.win).toBe(windows.windowFor("dev1"));
		expect(call?.caller.win).toBeInstanceOf(WebClientWindow);
		expect(call?.caller.win?.webContents.id).toBeLessThan(0);
		expect(call?.caller.browserWindow).toBeNull();
		expect(call?.caller.sender.id).toBe(call?.caller.win?.webContents.id);
	});

	it("refuses a paired connector import before a picker, file read or credential write", async () => {
		const { frame, settle, socket, invoke } = await rig();
		const pick = vi.fn(async () => "dummy-file");
		const accounts = { command: vi.fn(async () => ({ slack: [], google: [] })) };
		invoke.mockImplementation(async (_channel, caller, args) => connectorCommand(caller, args[0], accounts, pick));
		const requests = [
			{ action: "importSlack", mode: "url", path: "dummy-file" },
			{ action: "importSlack", mode: "url" },
			{ action: "importLinear" },
			{ action: "signInGoogle" },
		];
		for (const [id, request] of requests.entries()) {
			await frame({ t: "inv", id: id + 1, ch: BOT_CONNECTORS_COMMAND, a: [request] });
		}
		await settle();
		expect(socket.frames("res")).toEqual(requests.map((_, id) => expect.objectContaining({ id: id + 1, ok: false })));
		expect(invoke).toHaveBeenCalledTimes(requests.length);
		expect(pick).not.toHaveBeenCalled();
		// This is the host operation that reads the selection and stores the credential.
		expect(accounts.command).not.toHaveBeenCalled();
	});

	it("runs a snd through the registry and answers nothing", async () => {
		const { frame, settle, socket, send } = await rig();
		await frame({ t: "snd", ch: IPC_COMMANDS.RUNTIME_ERROR_REPORT, a: [{ message: "x" }] });
		await settle();
		expect(send).toHaveBeenCalledOnce();
		expect(socket.frames("res")).toEqual([]);
	});

	it("returns a handler's failure with its code, keeping the message the renderer parses", async () => {
		const { frame, settle, socket, invoke } = await rig();
		invoke.mockRejectedValueOnce(new Error("[session_running] Session is currently running"));
		await frame({ t: "inv", id: 1, ch: IPC_COMMANDS.SESSIONS_DELETE, a: [] });
		invoke.mockRejectedValueOnce("plain");
		await frame({ t: "inv", id: 2, ch: IPC_COMMANDS.SESSIONS_DELETE, a: [] });
		await settle();
		expect(socket.frames("res")).toEqual([
			{
				t: "res",
				id: 1,
				ok: false,
				e: { message: "[session_running] Session is currently running", code: "session_running" },
			},
			{ t: "res", id: 2, ok: false, e: { message: "plain" } },
		]);
	});

	it("answers a call whose result cannot be sent with an error, so the page never waits on it forever", async () => {
		const { frame, settle, socket, invoke } = await rig();
		invoke.mockResolvedValueOnce({ size: 1n });
		await frame({ t: "inv", id: 3, ch: IPC_COMMANDS.SESSIONS_LIST, a: [{ scope: "global" }] });
		await settle();
		expect(socket.frames("res")).toEqual([
			{
				t: "res",
				id: 3,
				ok: false,
				e: { message: expect.stringContaining("could not be sent") },
			},
		]);
	});

	it("reads a picture the page sent by upload back into the call before it runs, and the upload is gone", async () => {
		const { frame, settle, socket, callers, uploaded, uploads, refund } = await rig();
		uploaded.set("/up/dev1/a/image.jpeg", Buffer.from("JPEG"));
		const prompt = (images: unknown[]) => ({
			tabId: "t1",
			command: { type: "prompt", message: "look", images },
		});
		await frame({
			t: "inv",
			id: 3,
			ch: IPC_COMMANDS.RPC_COMMAND_FOR_TAB,
			a: [prompt([{ type: "image", mimeType: "image/jpeg", upload: "/up/dev1/a/image.jpeg" }])],
		});
		await vi.waitFor(async () => {
			await settle();
			expect(socket.frames("res")).toMatchObject([{ id: 3, ok: true }]);
		});
		expect(callers[0]?.args).toEqual([prompt([{ type: "image", mimeType: "image/jpeg", data: "SlBFRw==" }])]);
		expect(uploaded.size).toBe(0);
		// A picture already taken (or never this device's) fails the call, and nothing runs.
		await frame({
			t: "inv",
			id: 4,
			ch: IPC_COMMANDS.RPC_COMMAND_FOR_TAB,
			a: [prompt([{ type: "image", mimeType: "image/jpeg", upload: "/up/dev1/a/image.jpeg" }])],
		});
		await vi.waitFor(async () => {
			await settle();
			expect(socket.frames("res")).toHaveLength(2);
		});
		expect(callers).toHaveLength(1);
		expect(socket.frames("res")[1]).toMatchObject({ id: 4, ok: false, e: { code: "file_not_found" } });
		expect(uploads.take).toHaveBeenCalledWith("dev1", "/up/dev1/a/image.jpeg");
		expect(refund).toHaveBeenCalledOnce();
	});

	it("reads a file the page uploaded back into a send to a paired host, and refuses one it no longer holds", async () => {
		const { frame, settle, socket, callers, uploaded } = await rig();
		uploaded.set("/up/dev1/b/report.docx", Buffer.from("DOCX"));
		const request = { tabId: "t1", name: "report.docx", upload: "/up/dev1/b/report.docx" };
		await frame({ t: "inv", id: 3, ch: IPC_COMMANDS.FS_UPLOAD_TO_HOST, a: [request] });
		await vi.waitFor(async () => {
			await settle();
			expect(socket.frames("res")).toMatchObject([{ id: 3, ok: true }]);
		});
		expect(callers[0]?.args).toEqual([
			{ tabId: "t1", name: "report.docx", data: new Uint8Array(Buffer.from("DOCX")) },
		]);
		await frame({ t: "inv", id: 4, ch: IPC_COMMANDS.FS_UPLOAD_TO_HOST, a: [request] });
		await vi.waitFor(async () => {
			await settle();
			expect(socket.frames("res")).toHaveLength(2);
		});
		expect(callers).toHaveLength(1);
		expect(socket.frames("res")[1]).toMatchObject({ id: 4, ok: false, e: { code: "file_not_found" } });
	});

	it("passes inline pictures and calls without pictures on unchanged, without touching the uploads", async () => {
		const { frame, settle, callers, uploads } = await rig();
		const inline = {
			tabId: "t1",
			command: { type: "prompt", message: "x", images: [{ type: "image", mimeType: "image/png", data: "AA==" }] },
		};
		await frame({ t: "inv", id: 5, ch: IPC_COMMANDS.RPC_COMMAND_FOR_TAB, a: [inline] });
		await frame({ t: "snd", ch: IPC_COMMANDS.RUNTIME_ERROR_REPORT, a: [{ message: "x" }] });
		await settle();
		expect(callers.map(call => call.args)).toEqual([[inline], [{ message: "x" }]]);
		expect(uploads.take).not.toHaveBeenCalled();
	});

	it("converts a HEIC or HEIF picture with stock's image path whatever its size, and leaves model formats alone", async () => {
		const { frame, settle, socket, callers, uploaded, toModelImage } = await rig();
		uploaded.set("/up/dev1/a/image.heic", Buffer.from("HEIC"));
		uploaded.set("/up/dev1/b/image.jpeg", Buffer.from("JPEG"));
		const images = [
			{ type: "image", mimeType: "image/heic", upload: "/up/dev1/a/image.heic" },
			{ type: "image", mimeType: "image/jpeg", upload: "/up/dev1/b/image.jpeg" },
		];
		await frame({
			t: "inv",
			id: 6,
			ch: IPC_COMMANDS.RPC_COMMAND_FOR_TAB,
			a: [{ command: { type: "prompt", images } }],
		});
		await vi.waitFor(async () => {
			await settle();
			expect(socket.frames("res")).toHaveLength(1);
		});
		expect(callers[0]?.args).toEqual([
			{
				command: {
					type: "prompt",
					images: [
						{ type: "image", mimeType: "image/jpeg", data: `jpeg:${Buffer.from("HEIC").toString("base64")}` },
						{ type: "image", mimeType: "image/jpeg", data: Buffer.from("JPEG").toString("base64") },
					],
				},
			},
		]);
		expect(toModelImage).toHaveBeenCalledOnce();
		// A picture stock cannot convert fails the call; nothing raw reaches the model.
		toModelImage.mockRejectedValueOnce(new Error("undecodable"));
		uploaded.set("/up/dev1/c/image.heif", Buffer.from("HEIF"));
		const heif = [{ type: "image", mimeType: "image/heif", upload: "/up/dev1/c/image.heif" }];
		await frame({
			t: "inv",
			id: 7,
			ch: IPC_COMMANDS.RPC_COMMAND_FOR_TAB,
			a: [{ command: { type: "prompt", images: heif } }],
		});
		await vi.waitFor(async () => {
			await settle();
			expect(socket.frames("res")).toHaveLength(2);
		});
		expect(callers).toHaveLength(1);
		expect(socket.frames("res")[1]).toMatchObject({ id: 7, ok: false, e: { code: "unsupported_image" } });
	});

	it("tells the formats models refuse from the ones they take", () => {
		for (const mime of [
			"image/heic",
			"image/heif",
			"image/HEIC",
			"image/heic-sequence",
			"image/heif-sequence",
			"image/avif",
			"image/tiff",
			"image/bmp",
		])
			expect(convertsForModel(mime)).toBe(true);
		for (const mime of ["image/jpeg", "image/jpg", "image/png", "image/gif", "image/webp", "text/plain"])
			expect(convertsForModel(mime)).toBe(false);
	});

	it("answers ping with pong and ignores ack", async () => {
		const { frame, socket } = await rig();
		await frame({ t: "ping" });
		await frame({ t: "ack", seq: 3 });
		expect(socket.frames("pong")).toHaveLength(1);
	});
});

describe("channel policy and grants", () => {
	async function call(r: Rig, channel: string, dir: "inv" | "snd" = "inv") {
		const before = r.socket.sent.length;
		await r.frame(dir === "inv" ? { t: "inv", id: 1, ch: channel, a: [] } : { t: "snd", ch: channel, a: [] });
		await r.settle();
		return r.socket.sent.slice(before)[0];
	}

	it("refuses unknown channels, push channels, a window-bound boundary and the wrong direction", async () => {
		const r = await rig();
		const refused = { t: "res", id: 1, ok: false, e: { code: "web_forbidden" } };
		for (const channel of ["nope:nothing", IPC_EVENTS.EVENTS_BATCH, IPC_COMMANDS.UPDATER_LOCAL_BUILD]) {
			expect(await call(r, channel), channel).toMatchObject(refused);
		}
		// RUNTIME_ERROR_REPORT is a send channel; SESSIONS_LIST is an invoke channel.
		expect(await call(r, IPC_COMMANDS.RUNTIME_ERROR_REPORT)).toMatchObject(refused);
		expect(r.invoke).not.toHaveBeenCalled();
		await r.frame({ t: "snd", ch: IPC_COMMANDS.SESSIONS_LIST, a: [] });
		await r.settle();
		expect(r.send).not.toHaveBeenCalled();
	});

	it("allows a workspace viewer to open Home and requires bot administration to start a new bot chat", async () => {
		const reader = await rig({ grants: ["workspace"] });
		for (const rotate of [false, true]) {
			await reader.frame({
				t: "inv",
				id: rotate ? 2 : 1,
				ch: IPC_COMMANDS.SPAWN_TAB,
				a: [{ botHome: { id: "ada", rotate } }],
			});
			await reader.settle();
			expect(reader.socket.frames("res").at(-1)).toMatchObject(
				rotate ? { ok: false, e: { code: "web_forbidden" } } : { ok: true },
			);
		}
		expect(reader.invoke).toHaveBeenCalledTimes(1);
	});

	it("requires settings-write to change a host arrangement and workspace to receive it", async () => {
		const reader = await rig({ grants: ["workspace"] });
		const edit = { action: "layout", change: { op: "set-group-pinned", cwd: "/app", pinned: true } };
		await reader.frame({ t: "inv", id: 1, ch: SIDEBAR_PROJECTS_COMMAND, a: [edit, "paired-host"] });
		await reader.settle();
		expect(reader.socket.frames("res").at(-1)).toMatchObject({ ok: false, e: { code: "web_forbidden" } });
		expect(reader.invoke).not.toHaveBeenCalled();
		const nonReader = await rig({ grants: ["device-self"] });
		for (const r of [reader, nonReader]) {
			r.windows.windowFor("dev1").webContents.send(SIDEBAR_PROJECTS_STATE, { state: { projects: [] } });
			await r.host.flush();
		}
		expect(reader.socket.frames("evt").map(e => e.ch)).toContain(SIDEBAR_PROJECTS_STATE);
		expect(nonReader.socket.frames("evt").map(e => e.ch)).not.toContain(SIDEBAR_PROJECTS_STATE);
	});

	it("runs a notebook kernel (code on this computer) only for a device that holds workspace", async () => {
		const start = ["tab-active", { action: "start", path: "a.ipynb" }];
		const without = await rig({ grants: WEB_PERMISSIONS.filter(p => p !== "workspace") });
		await without.frame({ t: "inv", id: 1, ch: "notebook:request", a: start });
		await without.settle();
		expect(without.socket.frames("res").at(-1)).toMatchObject({ id: 1, ok: false, e: { code: "web_forbidden" } });
		expect(without.invoke).not.toHaveBeenCalled();
		const holder = await rig({ grants: ["workspace"] });
		await holder.frame({ t: "inv", id: 1, ch: "notebook:request", a: start });
		await holder.settle();
		expect(holder.socket.frames("res").at(-1)).toMatchObject({ id: 1, ok: true });
		expect(holder.invoke).toHaveBeenCalledWith("notebook:request", expect.anything(), start);
	});

	it("formats with a repository's command (code on this computer) only for a device that holds workspace", async () => {
		const request = [
			{ request: { action: "trust", path: "README.md", digest: "a".repeat(64) }, tabId: "tab-active" },
		];
		for (const grants of [["device-self"], WEB_PERMISSIONS.filter(p => p !== "workspace")]) {
			const without = await rig({ grants: grants as (typeof WEB_PERMISSIONS)[number][] });
			await without.frame({ t: "inv", id: 1, ch: "fs:format", a: request });
			await without.settle();
			expect(without.socket.frames("res").at(-1)).toMatchObject({ id: 1, ok: false, e: { code: "web_forbidden" } });
			expect(without.invoke).not.toHaveBeenCalled();
		}
		const holder = await rig({ grants: ["workspace"] });
		await holder.frame({ t: "inv", id: 1, ch: "fs:format", a: request });
		await holder.settle();
		expect(holder.socket.frames("res").at(-1)).toMatchObject({ id: 1, ok: true });
		expect(holder.invoke).toHaveBeenCalledWith("fs:format", expect.anything(), request);
	});

	it("uses the core's current grants when an existing socket submits a plugin command", async () => {
		const r = await rig();
		const command = { type: "set_plugin_enabled", pluginId: "demo", enabled: true };
		await r.host.device("dev1", ["workspace"]);
		await r.frame({ t: "inv", id: 1, ch: IPC_COMMANDS.RPC_COMMAND, a: [{ command }] });
		await r.settle();
		expect(r.socket.frames("res").at(-1)).toMatchObject({ ok: false, e: { code: "web_forbidden" } });
		expect(r.invoke).not.toHaveBeenCalled();
		await r.host.device("dev1", ["workspace", "extensions-admin"]);
		await r.frame({ t: "inv", id: 2, ch: IPC_COMMANDS.RPC_COMMAND, a: [{ command }] });
		await r.settle();
		expect(r.socket.frames("res").at(-1)).toMatchObject({ ok: true });
		expect(r.invoke).toHaveBeenCalledOnce();
	});

	it("refuses installing, turning on or approving plugin panels and editors without extensions-admin", async () => {
		const consent = { type: "plugin_ui_consent", plugin: "demo", contribution: "csvx", decision: "approve" };
		const owner = [
			consent,
			{ type: "marketplace_action", action: "install", plugin: "demo", marketplace: "m" },
			{ type: "marketplace_action", action: "upgrade", plugin: "demo@m" },
			{ type: "set_plugin_enabled", pluginId: "demo", enabled: true },
		];
		const reader = await rig({ grants: ["workspace", "device-self"] });
		for (const [at, command] of owner.entries()) {
			await reader.frame({ t: "inv", id: at + 1, ch: IPC_COMMANDS.RPC_COMMAND, a: [{ command }] });
			await reader.settle();
			expect(reader.socket.frames("res").at(-1), command.type).toMatchObject({
				ok: false,
				e: { code: "web_forbidden" },
			});
		}
		expect(reader.invoke).not.toHaveBeenCalled();
		// Reading what plugins bring stays with `workspace`.
		for (const command of [
			{ type: "get_plugin_ui" },
			{ type: "read_plugin_ui_surface", plugin: "demo", contribution: "csvx" },
			{ type: "marketplace_action", action: "list_available" },
		]) {
			await reader.frame({ t: "inv", id: 9, ch: IPC_COMMANDS.RPC_COMMAND_FOR_TAB, a: [{ command, tabId: "t" }] });
			await reader.settle();
		}
		expect(reader.invoke).toHaveBeenCalledTimes(3);
		const admin = await rig({ grants: ["workspace", "extensions-admin"] });
		await admin.frame({ t: "inv", id: 1, ch: IPC_COMMANDS.RPC_COMMAND, a: [{ command: consent }] });
		await admin.settle();
		expect(admin.invoke).toHaveBeenCalledOnce();
	});

	it("pushes a computer's schedules, webhook keys included, only to a device that may run them", async () => {
		const admin = await rig({ grants: ["workspace", "extensions-admin"] });
		const other = await rig({ grants: ["workspace"] });
		for (const r of [admin, other]) {
			r.windows.windowFor("dev1").webContents.send(SCHEDULES_STATE, { schedules: [], runs: [] });
			await r.host.flush();
		}
		expect(admin.socket.frames("evt").map(e => e.ch)).toContain(SCHEDULES_STATE);
		expect(other.socket.frames("evt").map(e => e.ch)).not.toContain(SCHEDULES_STATE);
	});

	it("pushes the CLI tools' progress only to a device that may read it (workspace, as cli-tools:get-state)", async () => {
		const state = { autoUpdate: true, tools: [] };
		const reader = await rig({ grants: ["workspace"] });
		const revoked = await rig({ grants: ["device-self"] });
		for (const r of [reader, revoked]) {
			r.windows.windowFor("dev1").webContents.send(IPC_EVENTS.CLI_TOOLS_STATE, state);
			await r.host.flush();
		}
		expect(reader.socket.frames("evt").filter(e => e.ch === IPC_EVENTS.CLI_TOOLS_STATE)).toEqual([
			{ t: "evt", seq: 1, ch: IPC_EVENTS.CLI_TOOLS_STATE, d: state },
		]);
		expect(revoked.socket.frames("evt")).toEqual([]);
	});

	it("pushes another window's file changes, their folder and paths, only to a device that may read the files (F02 delta review 4, blocker 2)", async () => {
		const change = { cwd: "/home/me/project", gone: ["src/A"], origin: "other-window" };
		const reader = await rig({ grants: ["workspace"] });
		const nonReader = await rig({ grants: ["device-self"] });
		for (const r of [reader, nonReader]) {
			r.windows.windowFor("dev1").webContents.send(IPC_EVENTS.FS_CHANGED, change);
			await core().call("web.router.test.pageSend", {
				wins: [r.windows.windowFor("dev1").webContents.id],
				ch: IPC_EVENTS.FS_CHANGED,
				data: change,
			});
			await r.host.flush();
		}
		expect(reader.socket.frames("evt").filter(e => e.ch === IPC_EVENTS.FS_CHANGED)).toEqual([
			{ t: "evt", seq: 1, ch: IPC_EVENTS.FS_CHANGED, d: change },
			{ t: "evt", seq: 2, ch: IPC_EVENTS.FS_CHANGED, d: change },
		]);
		expect(nonReader.socket.frames("evt")).toEqual([]);
	});

	it("lets each channel through exactly when the device holds its permission", { timeout: 60_000 }, async () => {
		const channels = (Object.entries(IPC_POLICY) as [IpcChannel, (typeof IPC_POLICY)[IpcChannel]][]).filter(
			([, policy]) => policy.dir !== "push" && policy.mode !== "boundary",
		);
		expect(channels.length).toBeGreaterThan(100);
		for (const [channel, policy] of channels) {
			if (policy.dir === "push" || policy.mode === "boundary") continue;
			const only = await rig({
				grants:
					channel === IPC_COMMANDS.REMOTE_SET_DEVICE_SECTION_ORDER
						? [policy.permission, "workspace"]
						: [policy.permission],
			});
			const allowed = await call(only, channel, policy.dir === "invoke" ? "inv" : "snd");
			if (policy.dir === "invoke") expect(allowed, channel).toMatchObject({ t: "res", ok: true });
			else expect(only.send, channel).toHaveBeenCalledOnce();
			const without = await rig({
				grants: WEB_PERMISSIONS.filter(p => p !== policy.permission),
			});
			const refused = await call(without, channel, policy.dir === "invoke" ? "inv" : "snd");
			if (policy.dir === "invoke")
				expect(refused, channel).toMatchObject({ ok: false, e: { code: "web_forbidden" } });
			expect(without.send, channel).not.toHaveBeenCalled();
		}
	});

	it("refuses device moves without access to the workspace whose sections would move", async () => {
		const r = await rig({ grants: ["settings-write"] });
		expect(await call(r, IPC_COMMANDS.REMOTE_SET_DEVICE_SECTION_ORDER)).toMatchObject({
			ok: false,
			e: { code: "web_forbidden" },
		});
		expect(r.invoke).not.toHaveBeenCalled();
	});

	it("serves pairing administration to a device with the default grants and refuses one a person narrowed (item 216)", async () => {
		const owner = await rig();
		expect(await call(owner, WEB_DEVICES_LIST)).toMatchObject({ t: "res", ok: true });
		expect(owner.invoke).toHaveBeenCalledOnce();
		const narrowed = await rig({ grants: ["workspace", "device-self"] });
		expect(await call(narrowed, WEB_DEVICES_LIST)).toMatchObject({ ok: false, e: { code: "web_forbidden" } });
		expect(narrowed.invoke).not.toHaveBeenCalled();
		// The project host selection stays a desktop window's (a `boundary`), whatever the device holds.
		for (const channel of [IPC_COMMANDS.WSL_PROJECT_GET, IPC_COMMANDS.WSL_PROJECT_SET])
			expect(await call(owner, channel)).toMatchObject({ ok: false, e: { code: "web_forbidden" } });
	});

	it("serves a web-only channel with the device's context and its own permission", async () => {
		const handler = vi.fn((context: { deviceId: string }) => ({ for: context.deviceId }));
		const webChannels: WebChannelTable = {
			"web:test.open": { dir: "invoke", permission: "desktop-control", handler },
			"web:test.heavy": {
				dir: "invoke",
				permission: "workspace",
				heavy: true,
				handler: () => new Promise(() => {}),
			},
		};
		const full = await rig({ webChannels });
		expect(await call(full, "web:test.open")).toMatchObject({ ok: true, v: { for: "dev1" } });
		const limited = await rig({ webChannels, grants: ["workspace"] });
		expect(await call(limited, "web:test.open")).toMatchObject({ ok: false, e: { code: "web_forbidden" } });
		// Four heavy calls at once; the fifth is refused.
		for (let i = 0; i < 4; i++) await limited.frame({ t: "inv", id: 10 + i, ch: "web:test.heavy", a: [] });
		await limited.settle();
		expect(await call(limited, "web:test.heavy")).toMatchObject({ ok: false, e: { code: "web_forbidden" } });
	});

	it("closes a socket whose device was revoked on its next call", async () => {
		const r = await rig();
		await r.revoke();
		await r.frame({ t: "inv", id: 1, ch: IPC_COMMANDS.SESSIONS_LIST, a: [] });
		await r.settle();
		expect(r.socket.closed?.code).toBe(CLOSE_REVOKED);
		expect(r.router.connectionCount("dev1")).toBe(0);
	});

	it("takes secret-looking keys out of all preferences", async () => {
		const r = await rig();
		r.invoke.mockResolvedValueOnce({ theme: "dark", githubToken: "x", apiKey: "y", language: "ko" });
		await r.frame({ t: "inv", id: 2, ch: IPC_COMMANDS.PREFS_GET, a: [{}] });
		r.invoke.mockResolvedValueOnce("secret-value");
		await r.frame({ t: "inv", id: 3, ch: IPC_COMMANDS.PREFS_GET, a: [{ key: "githubToken" }] });
		await r.settle();
		const [prefs, keyed] = r.socket.frames("res");
		expect(prefs).toMatchObject({ ok: true, v: { theme: "dark", language: "ko" } });
		expect((prefs as { v: object }).v).not.toHaveProperty("githubToken");
		expect(keyed).toMatchObject({ ok: true, v: "secret-value" });
	});

	it("lets a device write Mobile web settings only while it holds pairing-admin (item 216)", async () => {
		const mobileWeb = [{ key: "mobileWeb.enabled", value: false }];
		const owner = await rig();
		await owner.frame({ t: "inv", id: 4, ch: IPC_COMMANDS.PREFS_SET, a: mobileWeb });
		await owner.settle();
		expect(owner.socket.frames("res").at(-1)).toMatchObject({ id: 4, ok: true });
		expect(owner.invoke).toHaveBeenCalledOnce();
		const narrowed = await rig({ grants: WEB_PERMISSIONS.filter(p => p !== "pairing-admin") });
		expect(await call(narrowed, IPC_COMMANDS.PREFS_SET)).toMatchObject({ ok: true });
		await narrowed.frame({ t: "inv", id: 4, ch: IPC_COMMANDS.PREFS_SET, a: mobileWeb });
		await narrowed.settle();
		expect(narrowed.socket.frames("res").at(-1)).toMatchObject({ id: 4, ok: false, e: { code: "web_forbidden" } });
		expect(narrowed.invoke).toHaveBeenCalledOnce();
	});
});

describe("model quota", () => {
	const prompt = { command: { type: "prompt", message: "hi" }, timeoutMs: 1 };

	// The core accepts an invoke before main's async handler sends its answer back to this socket.
	async function request(connection: TestConnection, frame: { id: number; [key: string]: unknown }) {
		const reply = Promise.withResolvers<Extract<WebServerFrame, { t: "res" }>>();
		connection.socket.onFrame = received => {
			if (received.t === "res" && received.id === frame.id) reply.resolve(received);
		};
		try {
			await connection.receive(JSON.stringify(frame));
			return await reply.promise;
		} finally {
			connection.socket.onFrame = null;
		}
	}

	it("reserves before running a model command and refuses over the limit without running it", async () => {
		const r = await rig({ reserve: () => ({ ok: false, refusal: "requests" }) });
		await r.frame({ t: "inv", id: 1, ch: IPC_COMMANDS.RPC_COMMAND, a: [prompt] });
		await r.settle();
		expect(r.invoke).not.toHaveBeenCalled();
		expect(r.socket.frames("res")[0]).toMatchObject({ ok: false, e: { code: "remote_limit_reached" } });
	});

	it("does not count a command that never calls a model", async () => {
		const r = await rig();
		await r.frame({
			t: "inv",
			id: 1,
			ch: IPC_COMMANDS.RPC_COMMAND,
			a: [{ command: { type: "get_state" }, timeoutMs: 1 }],
		});
		await r.settle();
		expect(r.quota.reserve).not.toHaveBeenCalled();
		expect(r.invoke).toHaveBeenCalledOnce();
	});

	it("refunds an explicit host refusal, not an unknown outcome or a lookalike error from the model", async () => {
		const r = await rig();
		const failure = { type: "response", success: false, error: "not connected", code: "sidecar_not_connected" };
		r.invoke.mockResolvedValueOnce(modelNotStarted({ ...failure }));
		await r.frame({ t: "inv", id: 1, ch: IPC_COMMANDS.RPC_COMMAND_FOR_TAB, a: [{ tabId: "t", ...prompt }] });
		await r.settle();
		expect(r.refund).toHaveBeenCalledOnce();
		r.invoke.mockRejectedValueOnce(new Error("connection dropped"));
		await r.frame({ t: "inv", id: 2, ch: IPC_COMMANDS.RPC_COMMAND, a: [prompt] });
		r.invoke.mockResolvedValueOnce(failure);
		await r.frame({ t: "inv", id: 3, ch: IPC_COMMANDS.RPC_COMMAND, a: [prompt] });
		await r.settle();
		expect(r.invoke).toHaveBeenCalledTimes(3);
		expect(r.refund).toHaveBeenCalledOnce();
	});

	it("refuses an old page's unkeyed benchmark before reserving or running it", async () => {
		const r = await rig();
		const reply = await request(r.connection, { t: "inv", id: 1, ch: IPC_COMMANDS.BENCH_RUN, a: [{}] });
		expect(reply).toMatchObject({ ok: false, e: { code: "web_forbidden" } });
		expect(r.quota.reserve).not.toHaveBeenCalled();
		expect(r.invoke).not.toHaveBeenCalled();
	});

	it.each(["prompt", "mail", "benchmark"] as const)(
		"does not rerun a %s redelivered on another socket",
		async kind => {
			const dir = mkdtempSync(join(tmpdir(), "web-quota-replay-"));
			writeWebDevices(dir, [seededDevice({ deviceId: "dev1" }).record]);
			const quota = new PeerQuota("web", dir, () => {});
			onTestFinished(async () => {
				quota.close();
				// Wait for the core's background `web-devices.json` writer to finish before removing `dir`,
				// otherwise Windows rmdir fails with ENOTEMPTY while the writer is still replacing the file.
				await core()
					.call("web.devices.flush", { userData: dir })
					.catch(() => {});
				rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
			});
			const r = await rig({ reserve: quota.reserve.bind(quota) });
			if (kind === "mail") r.invoke.mockResolvedValueOnce({ success: true, data: "first recipient's reply" });
			else r.invoke.mockRejectedValueOnce(new Error("reply lost after dispatch"));
			const frame = (id: number, requestId: string, deliveryId: string) => {
				if (kind === "benchmark")
					return { t: "inv", id, requestId, ch: IPC_COMMANDS.BENCH_RUN, a: [{ models: ["m"], runs: 2 }] };
				const command =
					kind === "prompt"
						? { ...prompt.command, deliveryId }
						: {
								type: "agent_control_mail",
								details: { id: deliveryId },
								content: `body-${id}`,
								triggerTurn: true,
							};
				return {
					t: "inv",
					id,
					requestId,
					ch: IPC_COMMANDS.RPC_COMMAND_FOR_TAB,
					a: [{ tabId: `tab-${id}`, command }],
				};
			};
			await request(r.connection, frame(1, "first-invoke", "first-send"));
			await r.connection.dispose();
			const next = await r.host.attach("dev1");
			if (!next) throw new Error("reattach failed");
			// An outbox item or a mail id survives a fresh invoke, even when the page changes tab or content.
			const replay = await request(
				next,
				frame(2, kind === "benchmark" ? "first-invoke" : "retry-invoke", "first-send"),
			);
			expect(replay).toMatchObject({ ok: false, e: { code: "quota_duplicate" } });
			expect(r.invoke).toHaveBeenCalledOnce();
			expect(quota.view("dev1")?.usage.requests).toBe(kind === "benchmark" ? 2 : 1);
			// A fresh page also starts numbering replies at one. Its new work must run.
			expect(await request(next, frame(1, "second-invoke", "second-send"))).toMatchObject({ ok: true });
			expect(r.invoke).toHaveBeenCalledTimes(2);
			expect(quota.view("dev1")?.usage.requests).toBe(kind === "benchmark" ? 4 : 2);
		},
	);

	it("returns the outbox's original reply to the same phone, never to another phone using the same id", async () => {
		const a = await rig();
		const b = await rig({ deviceId: "dev2" });
		const deliveryId = randomUUID();
		const frame = (id: number) => ({
			t: "inv",
			id,
			ch: IPC_COMMANDS.RPC_COMMAND_FOR_TAB,
			a: [{ tabId: "t", command: { ...prompt.command, deliveryId, id: `rpc-${id}` } }],
		});
		const pending = Promise.withResolvers<unknown>();
		a.invoke.mockReturnValueOnce(pending.promise);
		await a.frame(frame(1));
		await a.connection.dispose();
		const next = await a.host.attach("dev1");
		if (!next) throw new Error("reattach failed");
		await next.receive(JSON.stringify({ ...frame(2), requestId: randomUUID() }));
		b.invoke.mockResolvedValueOnce({ success: true, data: "phone B" });
		expect(await request(b.connection, { ...frame(1), requestId: randomUUID() })).toMatchObject({
			ok: true,
			v: { data: "phone B" },
		});
		const reply2 = Promise.withResolvers<Extract<WebServerFrame, { t: "res" }>>();
		next.socket.onFrame = received => {
			if (received.t === "res" && received.id === 2) reply2.resolve(received);
		};
		pending.resolve({ success: true, data: "phone A" });
		try {
			if (!next.socket.frames("res").some(received => received.id === 2)) await reply2.promise;
		} finally {
			next.socket.onFrame = null;
		}
		await request(next, { ...frame(3), requestId: randomUUID() });
		expect(next.socket.frames("res")).toMatchObject([
			{ id: 2, ok: true, v: { id: "rpc-2", data: "phone A" } },
			{ id: 3, ok: true, v: { id: "rpc-3", data: "phone A" } },
		]);
		expect(a.quota.reserve).toHaveBeenCalledOnce();
		expect(a.invoke).toHaveBeenCalledOnce();
		expect(b.quota.reserve).toHaveBeenCalledOnce();
	});

	it.each(["runNow", "sampleCall"])("carries the %s identity to the scheduler across a reconnect", async action => {
		const r = await rig();
		const unkeyed = { t: "inv", id: 1, ch: SCHEDULES_COMMAND, a: [{ action, id: "routine" }, "paired-host"] };
		expect(await request(r.connection, unkeyed)).toMatchObject({ ok: false, e: { code: "web_forbidden" } });
		const frame = { ...unkeyed, requestId: "page-call" };
		await request(r.connection, frame);
		await r.connection.dispose();
		const next = await r.host.attach("dev1");
		if (!next) throw new Error("reattach failed");
		await request(next, { ...frame, id: 9 });
		const key = r.callers[0]?.caller.scheduleReservationId;
		expect(key).toMatch(/^web-[a-f0-9]{64}$/);
		expect(r.callers).toHaveLength(2);
		expect(r.callers[1]?.caller.scheduleReservationId).toBe(key);
		expect(r.quota.reserve).not.toHaveBeenCalled();
	});

	it("weighs a benchmark by models × runs and a model setup run as one", async () => {
		const r = await rig();
		await r.frame({
			t: "inv",
			id: 1,
			requestId: "bench",
			ch: IPC_COMMANDS.BENCH_RUN,
			a: [{ models: ["a", "b", "c"], runs: 4 }],
		});
		await r.frame({ t: "inv", id: 2, requestId: "setup", ch: IPC_COMMANDS.MODEL_SETUP_RUN, a: [{}] });
		await r.settle();
		expect(r.quota.reserve.mock.calls).toEqual([
			["dev1", 12, `web:${IPC_COMMANDS.BENCH_RUN}:bench`],
			["dev1", 1, `web:${IPC_COMMANDS.MODEL_SETUP_RUN}:setup`],
		]);
	});

	it("refuses plan and auto mode on before counting them or running them, and runs plan mode off", async () => {
		const r = await rig();
		const refused = (id: number, command: Record<string, unknown>) =>
			r.frame({ t: "inv", id, ch: IPC_COMMANDS.RPC_COMMAND_FOR_TAB, a: [{ tabId: "t", command, timeoutMs: 1 }] });
		await refused(1, { type: "set_plan_mode", enabled: true });
		await r.frame({
			t: "inv",
			id: 2,
			ch: IPC_COMMANDS.RPC_COMMAND,
			a: [{ command: { type: "auto_mode_decide", message: "refactor it" }, timeoutMs: 1 }],
		});
		await r.settle();
		expect(r.invoke).not.toHaveBeenCalled();
		expect(r.quota.reserve).not.toHaveBeenCalled();
		expect(r.socket.frames("res")).toMatchObject([
			{ id: 1, ok: true, v: { success: false, code: "mode_removed", error: expect.stringMatching(/Plan mode/) } },
			{ id: 2, ok: true, v: { success: false, code: "mode_removed" } },
		]);
		await refused(3, { type: "set_plan_mode", enabled: false });
		await r.settle();
		expect(r.invoke).toHaveBeenCalledOnce();
	});

	it("refuses a chat's turn scope from a page before counting it or running it", async () => {
		const r = await rig();
		const token = "0123456789abcdef0123456789abcdef";
		await r.frame({
			t: "inv",
			id: 1,
			ch: IPC_COMMANDS.RPC_COMMAND_FOR_TAB,
			a: [{ tabId: "t", command: { type: "agent_turn_scope", action: "clear", token }, timeoutMs: 1 }],
		});
		await r.frame({
			t: "inv",
			id: 2,
			ch: IPC_COMMANDS.RPC_COMMAND,
			a: [
				{
					command: { type: "agent_turn_scope", action: "start", scope: "read_only_look_around", bot: "b", token },
					timeoutMs: 1,
				},
			],
		});
		await r.settle();
		expect(r.invoke).not.toHaveBeenCalled();
		expect(r.quota.reserve).not.toHaveBeenCalled();
		expect(r.socket.frames("res")).toMatchObject([
			{ id: 1, ok: false, e: { code: "web_forbidden" } },
			{ id: 2, ok: false, e: { code: "web_forbidden" } },
		]);
	});

	it("charges a finished turn's tokens to the device that drove the tab, even while its page is hidden", async () => {
		const r = await rig();
		await r.frame({ t: "inv", id: 1, ch: IPC_COMMANDS.RPC_COMMAND_FOR_TAB, a: [{ tabId: "tab-9", ...prompt }] });
		await r.settle();
		await r.frame({ t: "presence", visible: false });
		const end: AgentSessionEvent = {
			type: "message_end",
			message: { role: "assistant", usage: { totalTokens: 321 } },
		} as AgentSessionEvent;
		r.windows.windowFor("dev1").webContents.send(IPC_EVENTS.EVENTS_BATCH, { tabId: "tab-9", payload: [end] });
		r.windows.windowFor("dev1").webContents.send(IPC_EVENTS.EVENTS_BATCH, { tabId: "tab-other", payload: [end] });
		expect(r.quota.record).toHaveBeenCalledExactlyOnceWith("dev1", { tokens: 321 });
	});
});

describe("events", () => {
	it("batches pushes for 75 ms and sends each as an evt with a rising seq", async () => {
		const r = await rig();
		const win = r.windows.windowFor("dev1");
		win.webContents.send(IPC_EVENTS.TAB_STATUS, { tabId: "a", status: "running" });
		win.webContents.send(IPC_EVENTS.TAB_LIST_CHANGED, { tabs: [] });
		expect(await r.host.pending()).toEqual([EVENT_BATCH_MS]);
		expect(r.socket.frames("evt")).toEqual([]);
		await r.host.flush();
		expect(r.socket.frames("evt")).toEqual([
			{ t: "evt", seq: 1, ch: IPC_EVENTS.TAB_STATUS, d: { tabId: "a", status: "running" } },
			{ t: "evt", seq: 2, ch: IPC_EVENTS.TAB_LIST_CHANGED, d: { tabs: [] } },
		]);
	});

	it("sends the events pushed before a call's answer ahead of it, as the desktop's IPC keeps them in order", async () => {
		// A status the tab pushed before the page's tab list was read used to wait out the batch window and land after
		// the list: a stale "no session file yet" over a known file made the page replace the tab's runtime, and the
		// text being typed in its composer went with it (web-no-reload.e2e.ts, 1 in about 4 under load).
		const r = await rig();
		const win = r.windows.windowFor("dev1");
		win.webContents.send(IPC_EVENTS.TAB_STATUS, { tabId: "a", status: "ready", sessionPath: null });
		await r.frame({ t: "inv", id: 9, ch: IPC_COMMANDS.SESSIONS_LIST, a: [{ scope: "global" }] });
		await r.settle();
		expect(r.socket.sent.map(frame => frame.t).filter(t => t === "evt" || t === "res")).toEqual(["evt", "res"]);
		// The batch window that held it sends nothing twice.
		await r.host.flush();
		expect(r.socket.frames("evt")).toHaveLength(1);
	});

	it("orders a native caller's private push before its reply without notifying its other page", async () => {
		const r = await rig();
		const other = await r.host.attach("dev1");
		if (!other) throw new Error("second page did not attach");
		r.invoke.mockImplementationOnce(async (_channel, caller) => {
			if (!caller.connId) throw new Error("no caller connection");
			r.router.deliverToConnection(caller.connId, WEB_PAIRING_REQUEST, {});
			r.router.deliverToConnection(caller.connId, IPC_EVENTS.TAB_STATUS, { tabId: "a", status: "ready" });
			return "answered";
		});
		await r.frame({ t: "inv", id: 9, ch: IPC_COMMANDS.SESSIONS_LIST, a: [{ scope: "global" }] });
		await r.settle();
		await r.host.flush();
		expect(r.socket.sent.filter(frame => frame.t === "evt" || frame.t === "res")).toEqual([
			{ t: "evt", seq: 1, ch: IPC_EVENTS.TAB_STATUS, d: { tabId: "a", status: "ready" } },
			{ t: "res", id: 9, ok: true, v: "answered" },
		]);
		expect(other.socket.frames("evt")).toEqual([]);
	});

	it("keeps item feeds scoped to source and page, including changes during negotiation", async () => {
		const r = await rig();
		const other = await r.host.attach("dev1");
		if (!other) throw new Error("second page did not attach");
		const id = r.connection.connId;
		const first = Promise.withResolvers<void>();
		const reading = r.router.readItemsFeed(id, null, () => first.promise);
		r.router.itemsV2Changed(null, false);
		r.router.itemsV2Changed(null, true);
		r.router.itemsV2Changed("other-host", false);
		first.resolve();
		await reading;
		await r.host.flush();
		expect(r.socket.frames("evt")).toEqual([
			{ t: "evt", seq: 1, ch: ITEMS_V2_CHANGED, d: { device: null, reseed: true } },
		]);
		expect(other.socket.frames("evt")).toEqual([]);
		const stale = Promise.withResolvers<string>();
		const older = r.router.readItemsFeed(id, null, () => stale.promise);
		const independent = r.router.readItemsFeed(other.connId, null, async () => "other seed");
		await expect(r.router.readItemsFeed(id, null, async () => "new delta")).resolves.toBe("new delta");
		await expect(independent).resolves.toBe("other seed");
		stale.resolve("old seed");
		await expect(older).rejects.toThrow("superseded");
		const later = Promise.withResolvers<void>();
		const pending = r.router.readItemsFeed(id, "other-host", () => later.promise);
		await r.connection.dispose();
		const replacement = await r.host.attach("dev1", id);
		if (!replacement) throw new Error("page did not reconnect");
		later.resolve();
		await expect(pending).rejects.toThrow("superseded");
		for (const device of [null, "other-host"]) r.router.itemsV2Changed(device, false);
		await r.host.flush();
		expect(replacement.socket.frames("evt")).toEqual([]);
		expect(other.socket.frames("evt")).toEqual([
			{ t: "evt", seq: 1, ch: ITEMS_V2_CHANGED, d: { device: null, reseed: false } },
		]);
	});

	it("broadcasts the files waiting for disk space and their recovery to both pages", async () => {
		const r = await rig();
		const other = await r.host.attach("dev1");
		if (!other) throw new Error("second page did not attach");
		r.router.publishDiskFull(["web-devices.json"]);
		r.router.publishDiskFull([]);
		await r.host.flush();
		for (const socket of [r.socket, other.socket]) {
			expect(socket.frames("evt")).toEqual([
				{ t: "evt", seq: 1, ch: IPC_EVENTS.DISK_FULL, d: { files: ["web-devices.json"] } },
				{ t: "evt", seq: 2, ch: IPC_EVENTS.DISK_FULL, d: { files: [] } },
			]);
		}
	});

	it("never widens a stale or malformed connection target to its device", async () => {
		const r = await rig();
		const stale = r.connection.connId;
		await r.connection.dispose();
		const replacement = await r.host.attach("dev1", stale);
		if (!replacement) throw new Error("page did not reconnect");
		for (const connId of [stale, null, 1, ""]) {
			core().push("web.deliver", { host: r.router.host, device: "dev1", connId, ch: IPC_EVENTS.TAB_STATUS });
		}
		await r.host.flush();
		expect(replacement.socket.frames("evt")).toEqual([]);
		expect(replacement.socket.frames("hello")[0]).toMatchObject({ resumed: true });
	});

	it("keeps a page that ended before its own push came from resuming, and resyncs a live page that missed one", async () => {
		const r = await rig();
		await r.connection.dispose();
		const target = { host: r.router.host, device: "dev1", connId: r.connection.connId, ch: IPC_EVENTS.TAB_STATUS };
		core().push("web.deliver", target);
		const back = await r.host.attach("dev1", r.connection.connId);
		expect(back?.socket.frames("hello")[0]).toMatchObject({ resumed: false });

		const live = await rig();
		core().push("web.deliver", {
			host: live.router.host,
			device: "dev1",
			connId: live.connection.connId,
			ch: IPC_EVENTS.TAB_STATUS,
			missed: true,
		});
		await live.host.sync();
		// Main is asked to prepare the page's resync, as for a page that missed a device-wide push.
		expect(live.resyncs).toEqual(["dev1", "dev1"]);
	});

	it("requires resync when even the last disconnected page missed a disk-full change", async () => {
		const r = await rig();
		await r.connection.dispose();
		r.router.publishDiskFull([]);
		const back = await r.host.attach("dev1", r.connection.connId);
		expect(back?.socket.frames("hello")[0]).toMatchObject({ resumed: false });
	});

	it("joins a tab's neighbouring batches and merges their streaming deltas", async () => {
		const r = await rig();
		const win = r.windows.windowFor("dev1");
		win.webContents.send(IPC_EVENTS.EVENTS_BATCH, { tabId: "a", payload: [text("Hel"), text("lo")] });
		win.webContents.send(IPC_EVENTS.EVENTS_BATCH, { tabId: "a", payload: [text(" wor"), text("ld")] });
		await r.host.flush();
		const sent = r.socket.frames("evt");
		expect(sent).toHaveLength(1);
		const batch = sent[0]?.d as { tabId: string; payload: Extract<AgentSessionEvent, { type: "message_update" }>[] };
		expect(batch.payload).toHaveLength(1);
		expect(batch.payload[0]?.assistantMessageEvent).toMatchObject({ type: "text_delta", delta: "Hello world" });
	});

	it("writes a streamed push's data once for every connection that sends it, and other pushes for each", async () => {
		const r = await rig();
		const second = await r.host.attach("dev1");
		const win = r.windows.windowFor("dev1");
		let written = 0;
		const counted = (label: string) => ({
			toJSON: () => {
				written++;
				return label;
			},
		});
		const batch = { tabId: "a", payload: [{ type: "agent_start", note: counted("x") }] };
		win.webContents.send(IPC_EVENTS.EVENTS_BATCH, batch);
		win.webContents.send(IPC_EVENTS.EVENTS_BATCH, { tabId: "a", payload: [{ type: "turn_start" }] });
		// The pool hands every window the same push object: another device's window costs no second text.
		r.router.deliver("dev2", IPC_EVENTS.EVENTS_BATCH, batch);
		await r.host.flush();
		expect(written).toBe(1);
		for (const socket of [r.socket, second?.socket]) {
			expect(socket?.frames("evt")).toEqual([
				{
					t: "evt",
					seq: 1,
					ch: IPC_EVENTS.EVENTS_BATCH,
					d: { tabId: "a", payload: [{ type: "agent_start", note: "x" }, { type: "turn_start" }] },
				},
			]);
		}
		// A status is an object its handler may change and push again: each push writes its own.
		const status = { tabId: "a", status: "ready", note: counted("y") };
		win.webContents.send(IPC_EVENTS.TAB_STATUS, status);
		win.webContents.send(IPC_EVENTS.TAB_STATUS, status);
		await r.host.flush();
		expect(written).toBe(3);
		expect(second?.socket.frames("evt")[1]).toEqual({
			t: "evt",
			seq: 2,
			ch: IPC_EVENTS.TAB_STATUS,
			d: { tabId: "a", status: "ready", note: "y" },
		});
	});

	it("keeps order across tabs and channels", async () => {
		const r = await rig();
		const win = r.windows.windowFor("dev1");
		win.webContents.send(IPC_EVENTS.EVENTS_BATCH, { tabId: "a", payload: [text("1")] });
		win.webContents.send(IPC_EVENTS.TAB_STATUS, { tabId: "a" });
		win.webContents.send(IPC_EVENTS.EVENTS_BATCH, { tabId: "a", payload: [text("2")] });
		win.webContents.send(IPC_EVENTS.EVENTS_BATCH, { tabId: "b", payload: [text("3")] });
		await r.host.flush();
		expect(r.socket.frames("evt").map(event => event.ch)).toEqual([
			IPC_EVENTS.EVENTS_BATCH,
			IPC_EVENTS.TAB_STATUS,
			IPC_EVENTS.EVENTS_BATCH,
			IPC_EVENTS.EVENTS_BATCH,
		]);
	});

	it("merges only slim updates of the same block of the same message", async () => {
		const r = await rig();
		const snapshot = text("a", {
			message: { role: "assistant", timestamp: 7, content: [{ type: "text", text: "a" }] },
		});
		const thinking = text("t", { assistantMessageEvent: { type: "thinking_delta", contentIndex: 0, delta: "t" } });
		const otherBlock = text("b", { assistantMessageEvent: { type: "text_delta", contentIndex: 1, delta: "b" } });
		const otherMessage = text("c", { message: { role: "assistant", timestamp: 8 } });
		const end: AgentSessionEvent = { type: "message_end", message: { role: "assistant" } } as AgentSessionEvent;
		r.windows.windowFor("dev1").webContents.send(IPC_EVENTS.EVENTS_BATCH, {
			tabId: "a",
			payload: [snapshot, text("b"), text("c"), thinking, otherBlock, otherMessage, end, text("d")],
		});
		await r.host.flush();
		const [sent] = r.socket.frames("evt");
		const merged = (sent?.d as { payload: AgentSessionEvent[] } | undefined)?.payload ?? [];
		expect(
			merged.map(event =>
				event.type === "message_update" ? (event.assistantMessageEvent as { delta: string }).delta : event.type,
			),
		).toEqual(["a", "bc", "t", "b", "c", "message_end", "d"]);
	});

	it("drops events and pushes meant for the desktop or the page itself", async () => {
		const r = await rig();
		const win = r.windows.windowFor("dev1");
		win.webContents.send(IPC_EVENTS.MENU_ACTION, { action: "x" });
		win.webContents.send(WEB_DEVICES_CHANGED, []);
		win.webContents.send(WEB_PAIRING_REQUEST, {});
		win.webContents.send("not-a-channel", {});
		const state = { tailnet: "ready", host: { enabled: true }, hosts: [], forgotten: [] };
		win.webContents.send(IPC_EVENTS.REMOTE_STATE, state);
		await r.host.flush();
		expect(r.socket.frames("evt")).toEqual([{ t: "evt", seq: 1, ch: IPC_EVENTS.REMOTE_STATE, d: state }]);
	});

	it("sends histories only to the page that requested v1, not other pages on the same device", async () => {
		const r = await rig();
		const modern = await r.host.attach("dev1");
		if (!modern) throw new Error("Second page did not connect");
		r.router.readLegacyItems(r.connection.connId, () => {});
		await r.router.readItemsFeed(modern.connId, null, async () => "seed");
		const state = { bots: [], items: [{ id: "one", events: [{ text: "old comment" }] }] };
		r.router.legacyItemsChanged(state);
		await r.host.flush();
		expect(r.socket.frames("evt")).toEqual([{ t: "evt", seq: 1, ch: BOTS_STATE, d: state }]);
		expect(modern.socket.frames("evt")).toEqual([]);
	});
	it("keeps the first requesting computer off paired pages in both bot state replies and pushes", async () => {
		const r = await rig();
		const state = { bots: [{ id: "a", legacyPeerRequest: "Work laptop" }, { id: "b" }], items: [] };
		const visible = { bots: [{ id: "a" }, { id: "b" }], items: [] };
		r.invoke.mockResolvedValueOnce(state);
		await r.frame({ t: "inv", id: 1, ch: BOTS_COMMAND, a: [{ action: "get" }] });
		await r.settle();
		r.windows.windowFor("dev1").webContents.send(BOTS_STATE, state);
		await r.host.flush();
		expect(r.socket.frames("res")).toEqual([{ t: "res", id: 1, ok: true, v: visible }]);
		expect(r.socket.frames("evt")).toEqual([{ t: "evt", seq: 1, ch: BOTS_STATE, d: visible }]);
		expect(state.bots[0]?.legacyPeerRequest).toBe("Work laptop");
		const seed = { protocol: 2, kind: "seed", bots: state.bots };
		r.invoke.mockResolvedValueOnce(seed);
		await r.frame({ t: "inv", id: 2, ch: ITEMS_V2_QUERY, a: [null, { protocol: 2, action: "itemsFeed" }] });
		await r.settle();
		expect(r.socket.frames("res").at(-1)).toEqual({ t: "res", id: 2, ok: true, v: { ...seed, bots: visible.bots } });
	});

	it("does not push the remote sidebar or its device IDs without the workspace grant needed to read it", async () => {
		const r = await rig({ grants: ["device-self"] });
		r.windows.windowFor("dev1").webContents.send(IPC_EVENTS.REMOTE_STATE, { deviceSectionOrder: ["local", "peer"] });
		await r.host.flush();
		expect(r.socket.frames("evt")).toEqual([]);
	});

	it("goes to every connection of the device, and not to another device's", async () => {
		const r = await rig();
		const second = await r.host.attach("dev1");
		await r.host.device("dev2", []);
		const stranger = await r.host.attach("dev2");
		r.windows.windowFor("dev1").webContents.send(IPC_EVENTS.TAB_STATUS, { tabId: "a" });
		await r.host.flush();
		expect(r.socket.frames("evt")).toHaveLength(1);
		expect(second?.socket.frames("evt")).toHaveLength(1);
		expect(stranger?.socket.frames("evt")).toHaveLength(0);
	});

	it("takes a push the core makes to the device's window under the same rules as main's", async () => {
		const r = await rig({ grants: ["device-self"] });
		const win = r.windows.windowFor("dev1");
		const send = (ch: string, data: unknown) =>
			core().call("web.router.test.pageSend", { wins: [win.webContents.id], ch, data });
		await send(IPC_EVENTS.TAB_STATUS, { tabId: "a" });
		await send(WEB_DEVICES_CHANGED, []);
		await send(IPC_EVENTS.REMOTE_STATE, { deviceSectionOrder: ["local"] });
		await r.host.flush();
		expect(r.socket.frames("evt")).toEqual([{ t: "evt", seq: 1, ch: IPC_EVENTS.TAB_STATUS, d: { tabId: "a" } }]);
		r.windows.destroy("dev1");
		await send(IPC_EVENTS.TAB_STATUS, { tabId: "b" });
		await r.host.flush();
		expect(r.socket.frames("evt")).toHaveLength(1);
	});
});

describe("presence", () => {
	it("stops the streams while hidden, keeps status pushes, and sends hello again when visible", async () => {
		const r = await rig();
		const win = r.windows.windowFor("dev1");
		await r.frame({ t: "presence", visible: false });
		win.webContents.send(IPC_EVENTS.EVENTS_BATCH, { tabId: "a", payload: [text("x")] });
		win.webContents.send(IPC_EVENTS.SUBAGENT_FRAMES, []);
		win.webContents.send(IPC_EVENTS.TAB_STATUS, { tabId: "a", status: "running" });
		await r.host.flush();
		expect(r.socket.frames("evt").map(frame => frame.ch)).toEqual([IPC_EVENTS.TAB_STATUS]);
		const hellos = r.socket.frames("hello").length;
		await r.frame({ t: "presence", visible: true });
		expect(r.socket.frames("hello")).toHaveLength(hellos + 1);
		expect(r.socket.frames("hello").at(-1)).toMatchObject({ resumed: false });
		win.webContents.send(IPC_EVENTS.EVENTS_BATCH, { tabId: "a", payload: [text("y")] });
		await r.host.flush();
		expect(r.socket.frames("evt").at(-1)?.ch).toBe(IPC_EVENTS.EVENTS_BATCH);
	});

	it("asks for whole stream snapshots whenever a hello sends the page to resync, never on a resumed one", async () => {
		const r = await rig();
		// The first hello of a page load counts: that page holds no stream yet.
		expect(r.resyncs).toEqual(["dev1"]);
		await r.frame({ t: "presence", visible: false });
		r.windows.windowFor("dev1").webContents.send(IPC_EVENTS.EVENTS_BATCH, { tabId: "a", payload: [text("x")] });
		await r.frame({ t: "presence", visible: true });
		expect(r.resyncs).toEqual(["dev1", "dev1"]);
		r.windows.windowFor("dev1").webContents.send(IPC_EVENTS.TAB_STATUS, { tabId: "a" });
		await r.host.flush();
		await r.frame({ t: "ack", seq: r.socket.frames("evt").at(-1)?.seq ?? 0 });
		await r.connection.dispose();
		await r.host.attach("dev1", r.connection.connId);
		expect(r.resyncs).toEqual(["dev1", "dev1"]);
	});

	it("drops a stream already queued when the page hides before the batch goes out", async () => {
		const r = await rig();
		const win = r.windows.windowFor("dev1");
		win.webContents.send(IPC_EVENTS.EVENTS_BATCH, { tabId: "a", payload: [text("x")] });
		await r.frame({ t: "presence", visible: false });
		await r.host.flush();
		expect(r.socket.frames("evt")).toEqual([]);
	});

	it("comes back without a hello when nothing streamed while hidden, and sends what queued meanwhile", async () => {
		const r = await rig();
		const win = r.windows.windowFor("dev1");
		const hellos = r.socket.frames("hello").length;
		await r.frame({ t: "presence", visible: false });
		await r.frame({ t: "presence", visible: true });
		win.webContents.send(IPC_EVENTS.TAB_STATUS, { tabId: "a", status: "idle" });
		await r.frame({ t: "presence", visible: false });
		await r.frame({ t: "presence", visible: true });
		await r.host.flush();
		expect(r.socket.frames("hello")).toHaveLength(hellos);
		expect(r.socket.frames("evt").map(frame => frame.ch)).toEqual([IPC_EVENTS.TAB_STATUS]);
	});

	it("tells whether any socket of a device has its page in the foreground (what keeps Web Push quiet)", async () => {
		const r = await rig();
		expect(r.router.isDeviceVisible("dev1")).toBe(true);
		expect(r.router.isDeviceVisible("nobody")).toBe(false);
		await r.frame({ t: "presence", visible: false });
		expect(r.router.isDeviceVisible("dev1")).toBe(false);
		// A second socket of the same device that is in the foreground makes the device visible.
		const second = await r.host.attach("dev1");
		expect(r.router.isDeviceVisible("dev1")).toBe(true);
		await second?.receive(JSON.stringify({ t: "presence", visible: false }));
		expect(r.router.isDeviceVisible("dev1")).toBe(false);
		await r.frame({ t: "presence", visible: true });
		expect(r.router.isDeviceVisible("dev1")).toBe(true);
		await r.connection.dispose();
		await second?.dispose();
		expect(r.router.isDeviceVisible("dev1")).toBe(false);
	});
});

describe("resume", () => {
	/** A page reconnects on a new socket, offering `resumeFrom` (its last connection's id); the hello it gets. */
	async function reconnect(r: Rig, resumeFrom: string) {
		const connection = await r.host.attach("dev1", resumeFrom);
		return connection?.socket.frames("hello")[0];
	}

	it("resumes a connection whose page acknowledged every event when no push came since", async () => {
		const r = await rig();
		r.windows.windowFor("dev1").webContents.send(IPC_EVENTS.TAB_STATUS, { tabId: "a" });
		await r.host.flush();
		await r.frame({ t: "ack", seq: r.socket.frames("evt").at(-1)?.seq ?? 0 });
		await r.connection.dispose();
		expect(await reconnect(r, r.connection.connId)).toMatchObject({ resumed: true });
		// The id is good once.
		expect(await reconnect(r, r.connection.connId)).toMatchObject({ resumed: false });
	});

	it("does not resume a page that missed an event: unacknowledged, still queued, pushed since, or dropped hidden", async () => {
		const unacked = await rig();
		unacked.windows.windowFor("dev1").webContents.send(IPC_EVENTS.TAB_STATUS, { tabId: "a" });
		await unacked.host.flush();
		await unacked.connection.dispose();
		expect(await reconnect(unacked, unacked.connection.connId)).toMatchObject({ resumed: false });

		const queued = await rig();
		queued.windows.windowFor("dev1").webContents.send(IPC_EVENTS.TAB_STATUS, { tabId: "a" });
		await queued.connection.dispose();
		expect(await reconnect(queued, queued.connection.connId)).toMatchObject({ resumed: false });

		const later = await rig();
		await later.connection.dispose();
		later.windows.windowFor("dev1").webContents.send(IPC_EVENTS.TAB_STATUS, { tabId: "a" });
		expect(await reconnect(later, later.connection.connId)).toMatchObject({ resumed: false });

		const hidden = await rig();
		await hidden.frame({ t: "presence", visible: false });
		hidden.windows.windowFor("dev1").webContents.send(IPC_EVENTS.EVENTS_BATCH, { tabId: "a", payload: [text("x")] });
		await hidden.connection.dispose();
		expect(await reconnect(hidden, hidden.connection.connId)).toMatchObject({ resumed: false });

		const expired = await rig();
		await expired.connection.dispose();
		expired.clock.now += RESUME_WINDOW_MS + 1;
		expect(await reconnect(expired, expired.connection.connId)).toMatchObject({ resumed: false });

		const stranger = await rig();
		expect(await reconnect(stranger, "not-a-connection")).toMatchObject({ resumed: false });
	});

	it("retires the page's old connection the server had not seen drop, judging it as of then", async () => {
		const r = await rig();
		await r.host.retire("dev1", r.connection.connId);
		expect(r.socket.closed?.code).toBe(1001);
		expect(r.router.connectionCount("dev1")).toBe(0);
		expect(await reconnect(r, r.connection.connId)).toMatchObject({ resumed: true });
	});
});

describe("limits", () => {
	it("closes a socket that floods past the burst", async () => {
		const flood = await rig();
		for (let i = 0; i < MESSAGE_BURST + 5; i++) await flood.frame({ t: "ping" });
		expect(flood.socket.closed?.code).toBe(CLOSE_RATE_LIMITED);
	});

	it("closes on a frame over 1 MiB and on one that is not a frame", async () => {
		const big = await rig();
		await big.connection.receive("x".repeat(MAX_FRAME_BYTES + 1));
		expect(big.socket.closed?.code).toBe(CLOSE_TOO_BIG);
		for (const junk of [
			"not json",
			JSON.stringify({ t: "nope" }),
			JSON.stringify({ t: "inv", id: "x", ch: "c", a: [] }),
		]) {
			const r = await rig();
			await r.connection.receive(junk);
			expect(r.socket.closed?.code, junk).toBe(CLOSE_POLICY);
		}
	});

	it("allows four connections a device", async () => {
		const r = await rig();
		for (let i = 1; i < MAX_CONNECTIONS_PER_DEVICE; i++) expect(await r.host.attach("dev1")).not.toBeNull();
		expect(await r.host.attach("dev1")).toBeNull();
		expect(await r.host.attach("dev2")).toBeNull();
		await r.host.device("dev2", []);
		expect(await r.host.attach("dev2")).not.toBeNull();
	});

	it("closes every socket of a device, and forgets each one's Files-edit report", async () => {
		const r = await rig();
		const other = await r.host.attach("dev1");
		const report = { t: "inv", id: 1, ch: IPC_COMMANDS.FILE_EDIT_REPORT, a: [{ dirtyTabId: "t1" }] };
		await r.frame(report);
		await other?.receive(JSON.stringify(report));
		expect(await r.host.edits("dev1", "t1")).toBe("dirty");
		r.router.closeDevice("dev1", CLOSE_REVOKED, "revoked");
		await r.host.sync();
		expect(r.socket.closed).toEqual({ code: CLOSE_REVOKED, reason: "revoked" });
		expect(other?.socket.closed?.code).toBe(CLOSE_REVOKED);
		expect(r.router.isConnected("dev1")).toBe(false);
		expect(await r.host.edits("dev1", "t1")).toBe("unreported");
	});
});

describe("a connection's calls", () => {
	it("carries the connection id on the caller of each call", async () => {
		const r = await rig();
		const second = await r.host.attach("dev1");
		if (!second) throw new Error("attach failed");
		await r.frame({ t: "inv", id: 1, ch: IPC_COMMANDS.SESSIONS_LIST, a: [{ scope: "global" }] });
		await second.receive(
			JSON.stringify({ t: "inv", id: 1, ch: IPC_COMMANDS.SESSIONS_LIST, a: [{ scope: "global" }] }),
		);
		await r.settle();
		expect(r.callers.map(call => call.caller.connId)).toEqual([r.connection.connId, second.connId]);
		expect(r.connection.connId).not.toBe(second.connId);
	});
});

// The Files-edit report store is the core's router's (`file_edits.rs`, C2): a frame's report is recorded in the
// frame's own run under the lock that ends connections, so a frame read before a drop lands before it and an ended
// connection's frames are refused (formal/web-close-reports: `Deliver`, `Drop`, the `SplitDispatch` mutation).
describe("a page's Files-edit report", () => {
	const report = (dirtyTabId: string | null, id = 1) => ({
		t: "inv",
		id,
		ch: IPC_COMMANDS.FILE_EDIT_REPORT,
		a: [{ dirtyTabId }],
	});

	it("is kept by the core per connection and answered there: main hears that one came, never the call", async () => {
		const r = await rig();
		const second = await r.host.attach("dev1");
		if (!second) throw new Error("attach failed");
		expect(await r.host.edits("dev1", "t1")).toBe("unreported");
		await r.frame(report("t1"));
		await second.receive(JSON.stringify(report(null)));
		await r.settle();
		expect(await r.host.edits("dev1", "t1")).toBe("dirty");
		expect(await r.host.edits("dev1", "t2")).toBe("clean");
		expect(await r.host.edits("dev2", "t1")).toBe("unreported");
		expect(r.socket.frames("res")).toEqual([{ t: "res", id: 1, ok: true }]);
		expect(r.callers).toEqual([]);
		expect(r.fileEditReports).toEqual(["dev1", "dev1"]);
	});

	it("forgets an ended connection's report and takes nothing it sent after; the other page's word stands", async () => {
		const r = await rig();
		const second = await r.host.attach("dev1");
		if (!second) throw new Error("attach failed");
		await r.frame(report("t1"));
		await second.receive(JSON.stringify(report(null)));
		await r.connection.dispose();
		expect(await r.host.edits("dev1", "t1")).toBe("clean");
		await r.frame(report("t1", 2));
		expect(await r.host.edits("dev1", "t1")).toBe("clean");
		await second.dispose();
		expect(await r.host.edits("dev1", "t1")).toBe("unreported");
	});

	it("takes no report whose arguments carry anything beyond {dirtyTabId}, a picture least of all", async () => {
		const r = await rig();
		r.uploaded.set("/up/dev1/a/image.png", Buffer.from("PNG"));
		const picture = { type: "image", mimeType: "image/png", upload: "/up/dev1/a/image.png" };
		const shapes = [
			[{ dirtyTabId: "t1", extra: picture }],
			[{ dirtyTabId: "t1" }, picture],
			[{ dirtyTabId: "t1", x: 1 }],
			[{ dirtyTabId: 7 }],
			[],
		];
		for (const [index, a] of shapes.entries())
			await r.frame({ t: "inv", id: index + 1, ch: IPC_COMMANDS.FILE_EDIT_REPORT, a });
		await r.settle();
		expect(await r.host.edits("dev1", "t1")).toBe("unreported");
		expect(r.socket.frames("res")).toHaveLength(shapes.length);
		expect(r.uploads.take).not.toHaveBeenCalled();
		expect(r.callers).toEqual([]);
		expect(r.fileEditReports).toEqual([]);
	});
});

describe("heartbeat", () => {
	it("pings every tick and ends a socket only after three quiet ticks in a row", async () => {
		const r = await rig();
		for (let tick = 1; tick < HEARTBEAT_MAX_MISSES; tick++) {
			r.clock.now += HEARTBEAT_MS;
			await r.host.tick();
		}
		expect(r.socket.terminated).toBe(false);
		expect(r.socket.pings).toBe(HEARTBEAT_MAX_MISSES - 1);
		expect(r.socket.frames("ping")).toHaveLength(HEARTBEAT_MAX_MISSES - 1);
		r.clock.now += HEARTBEAT_MS;
		await r.host.tick();
		expect(r.socket.terminated).toBe(true);
		expect(r.router.isConnected("dev1")).toBe(false);
	});

	it("is satisfied by any message, including the page's pong", async () => {
		const r = await rig();
		for (let tick = 0; tick < 10; tick++) {
			r.clock.now += HEARTBEAT_MS;
			await r.frame({ t: "pong" });
			await r.host.tick();
		}
		expect(r.socket.terminated).toBe(false);
	});

	it("does not count a tick that ran late (the machine slept)", async () => {
		const r = await rig();
		r.clock.now += HEARTBEAT_MS;
		await r.host.tick();
		r.clock.now += HEARTBEAT_MS;
		await r.host.tick();
		r.clock.now += HEARTBEAT_MS * 10;
		await r.host.tick();
		r.clock.now += HEARTBEAT_MS;
		await r.host.tick();
		expect(r.socket.terminated).toBe(false);
	});
});

describe("binary and media results", () => {
	it("returns a small file inline as base64 and a large one behind a blob URL", async () => {
		const r = await rig();
		r.invoke.mockResolvedValueOnce({
			ok: true,
			data: new Uint8Array([104, 105]),
			mime: "text/plain",
			size: 2,
			truncated: false,
		});
		await r.frame({ t: "inv", id: 1, ch: IPC_COMMANDS.FS_READ_BINARY, a: [{}] });
		r.invoke.mockResolvedValueOnce({
			ok: true,
			data: new Uint8Array(600 * 1024),
			mime: "image/png",
			size: 600 * 1024,
		});
		await r.frame({ t: "inv", id: 2, ch: IPC_COMMANDS.FS_READ_BINARY, a: [{}] });
		await r.settle();
		const [small, large] = r.socket.frames("res") as { v: Record<string, unknown> }[];
		expect(small?.v).toEqual({ ok: true, mime: "text/plain", size: 2, truncated: false, dataBase64: "aGk=" });
		expect(large?.v).not.toHaveProperty("data");
		expect(large?.v.blobUrl).toMatch(/^\/blob\/[\w-]+$/);
		expect(await r.blobs.count()).toBe(1);
	});

	it("hands a file the page saves for itself out like a read: behind a blob URL past the inline size", async () => {
		const r = await rig();
		r.invoke.mockResolvedValueOnce({
			ok: true,
			data: new Uint8Array(600 * 1024),
			mime: "application/zip",
			size: 600 * 1024,
		});
		await r.frame({ t: "inv", id: 1, ch: IPC_COMMANDS.FS_SAVE_COPY, a: [{ path: "out/app.zip" }] });
		await r.settle();
		const [saved] = r.socket.frames("res") as { v: Record<string, unknown> }[];
		expect(saved?.v).not.toHaveProperty("data");
		expect(saved?.v.blobUrl).toMatch(/^\/blob\/[\w-]+$/);
	});

	it("hands a player's stream out as a /blob URL and translates the release back", async () => {
		const open = vi.fn();
		const r = await rig();
		(r.router.deps as { mediaOpen?: unknown }).mediaOpen = open;
		r.invoke.mockResolvedValueOnce({ ok: true, url: "momo-media://stream/tok", mime: "video/webm", size: 9 });
		await r.frame({ t: "inv", id: 1, ch: IPC_COMMANDS.FS_MEDIA_STREAM, a: [{ path: "a.webm" }] });
		await r.settle();
		const url = (r.socket.frames("res")[0] as { v: { url: string } }).v.url;
		expect(url).toMatch(/^\/blob\/[\w-]+$/);
		expect(await r.blobs.mediaUrl("dev1", url)).toBe("momo-media://stream/tok");
		await r.frame({ t: "snd", ch: IPC_COMMANDS.FS_MEDIA_RELEASE, a: [url] });
		await vi.waitFor(() => expect(r.send.mock.calls[0]?.[2]).toEqual(["momo-media://stream/tok"]));
		expect(await r.blobs.mediaUrl("dev1", url)).toBeNull();
	});
});

describe("pictures of a transcript", () => {
	interface PushedMessages {
		payload: { message: { content: unknown[] } }[];
	}
	interface Answered {
		v: { data: { messages?: { content: unknown[] }[]; note?: string } };
	}
	const bigPicture = Buffer.alloc(PAGE_IMAGE_MIN_CHARS).toString("base64");
	const userMessage = {
		role: "user",
		content: [
			{ type: "text", text: "look" },
			{ type: "image", mimeType: "image/jpeg", data: bigPicture },
			{ type: "image", mimeType: "image/png", data: "iVBORw0KGgo=" },
		],
	};
	const end = { type: "message_end", message: userMessage } as AgentSessionEvent;
	const lifted = {
		type: "image",
		mimeType: "image/jpeg",
		data: "",
		blobUrl: expect.stringMatching(/^\/blob\/[\w-]+$/),
	};

	it("pushes a large picture of a message as a blob URL, so the frame stays small", async () => {
		const r = await rig();
		r.windows.windowFor("dev1").webContents.send(IPC_EVENTS.EVENTS_BATCH, { tabId: "tab-a", payload: [end] });
		await r.host.flush();
		const [sent] = r.socket.frames("evt");
		const pushed = sent?.d as PushedMessages;
		expect(pushed.payload[0]?.message.content[1]).toEqual(lifted);
		expect(pushed.payload[0]?.message.content[2]).toEqual(userMessage.content[2]);
		expect(JSON.stringify(sent).length).toBeLessThan(1024);
		expect(await r.blobs.count()).toBe(1);
	});

	it("answers a transcript read with the same blob URLs, and no other answer is touched", async () => {
		const r = await rig();
		r.invoke.mockResolvedValueOnce({ success: true, data: { messages: [userMessage] } });
		r.invoke.mockResolvedValueOnce({ success: true, data: { note: bigPicture } });
		const command = (type: string) => [{ tabId: "tab-a", command: { type } }];
		await r.frame({ t: "inv", id: 1, ch: IPC_COMMANDS.RPC_COMMAND_FOR_TAB, a: command("get_transcript_page") });
		await r.frame({ t: "inv", id: 2, ch: IPC_COMMANDS.RPC_COMMAND_FOR_TAB, a: command("get_state") });
		await r.settle();
		const [page, state] = r.socket.frames("res") as unknown as Answered[];
		expect(page?.v.data.messages?.[0]?.content[1]).toEqual(lifted);
		expect(state?.v.data.note).toBe(bigPicture);
		expect(await r.blobs.count()).toBe(1);
	});

	it("releases a tab's pictures when the device's tab list no longer holds the tab", async () => {
		const r = await rig();
		const win = r.windows.windowFor("dev1");
		win.webContents.send(IPC_EVENTS.EVENTS_BATCH, { tabId: "tab-a", payload: [end] });
		win.webContents.send(IPC_EVENTS.EVENTS_BATCH, { tabId: "tab-b", payload: [end] });
		await r.host.flush();
		expect(await r.blobs.count()).toBe(2);
		win.webContents.send(IPC_EVENTS.TAB_LIST_CHANGED, { tabs: [{ tabId: "tab-b" }] });
		await vi.waitFor(async () => expect(await r.blobs.count()).toBe(1));
		win.webContents.send(IPC_EVENTS.TAB_LIST_CHANGED, { tabs: [] });
		await vi.waitFor(async () => expect(await r.blobs.count()).toBe(0));
	});

	it("releases a closed tab's blobs even after the device's disconnected push was already counted", async () => {
		const r = await rig();
		const win = r.windows.windowFor("dev1");
		win.webContents.send(IPC_EVENTS.EVENTS_BATCH, { tabId: "tab-a", payload: [end] });
		await r.host.flush();
		expect(await r.blobs.count()).toBe(1);
		await r.connection.dispose();
		win.webContents.send(IPC_EVENTS.TAB_STATUS, { tabId: "tab-a", status: "ready" });
		win.webContents.send(IPC_EVENTS.TAB_LIST_CHANGED, { tabs: [] });
		await vi.waitFor(async () => expect(await r.blobs.count()).toBe(0));
	});

	it("makes no blob for a page that is hidden, whose streamed pushes the core drops", async () => {
		const r = await rig();
		await r.frame({ t: "presence", visible: false });
		await r.settle();
		r.windows.windowFor("dev1").webContents.send(IPC_EVENTS.EVENTS_BATCH, { tabId: "tab-a", payload: [end] });
		await r.host.flush();
		expect(await r.blobs.count()).toBe(0);
	});
});

describe("virtual windows", () => {
	it("gives each device its own negative id, keeps it parked across sockets and closes it on revoke", async () => {
		const r = await rig();
		const a = r.windows.windowFor("dev1");
		const b = r.windows.windowFor("dev2");
		expect(a.webContents.id).toBeLessThan(0);
		expect(b.webContents.id).not.toBe(a.webContents.id);
		expect(r.windows.windowFor("dev1")).toBe(a);
		await r.connection.close(1000, "bye");
		expect(a.isDestroyed()).toBe(false);
		const closed = vi.fn();
		const destroyed = vi.fn();
		a.once("closed", closed);
		a.webContents.once("destroyed", destroyed);
		r.windows.destroy("dev1");
		expect(closed).toHaveBeenCalledOnce();
		expect(destroyed).toHaveBeenCalledOnce();
		expect(a.isDestroyed()).toBe(true);
		expect(r.windows.has("dev1")).toBe(false);
		const fresh = r.windows.windowFor("dev1");
		expect(fresh).not.toBe(a);
	});
});

const atThreshold = Buffer.alloc((PAGE_IMAGE_MIN_CHARS * 3) / 4, 0x5a).toString("base64");
const picture = { type: "image", mimeType: "image/jpeg", data: atThreshold };

function serve(userData: string, deviceId: string, target: string) {
	return core().call<{ status: number; headers: [string, string][] }>("web.blobs.serve", {
		userData,
		deviceId,
		target,
	});
}

describe("transcript pictures at the page socket", () => {
	it("lifts stock's image positions at the threshold without changing other records or the original", async () => {
		const r = await rig();
		const small = { ...picture, data: atThreshold.slice(4) };
		const queue = { type: "queue_update", steering: [{ images: [picture] }] };
		const malformed = { ...picture, mimeType: "text/html", images: [picture] };
		const message = {
			content: [picture, small, malformed],
			details: { images: [{ data: atThreshold, mimeType: "image/webp", blobUrl: "old" }] },
			notes: [picture, queue, "x\ud800"],
		};
		r.invoke.mockResolvedValueOnce(message);
		await r.frame({ t: "inv", id: 1, ch: IPC_COMMANDS.SESSIONS_MESSAGES, a: [] });
		await r.settle();
		const url = expect.stringMatching(/^\/blob\/[\w-]{32}$/);
		expect(r.socket.frames("res")[0]).toMatchObject({
			ok: true,
			v: {
				content: [{ ...picture, data: "", blobUrl: url }, small, malformed],
				details: { images: [{ data: "", mimeType: "image/webp", blobUrl: url }] },
				notes: message.notes,
			},
		});
		expect(picture.data).toBe(atThreshold);
		r.router.deliver("dev1", IPC_EVENTS.TAB_LIST_CHANGED, { tabs: [] });
		expect(await r.blobs.count()).toBe(2);
		r.blobs.releaseDevice("dev1");
		expect(await r.blobs.count()).toBe(0);
	});

	it("serves each device's own URL and releases only that device's closed tabs", async () => {
		const r = await rig();
		await r.host.device("dev2", []);
		const other = await r.host.attach("dev2");
		if (!other) throw new Error("second device did not connect");
		const batch = { tabId: "same", payload: [{ content: [picture] }] };
		for (const device of ["dev1", "dev2"]) r.router.deliver(device, IPC_EVENTS.SUBAGENT_FRAMES, batch);
		await r.host.flush();
		const urls = [r.socket, other.socket].map(socket => {
			const event = socket.frames("evt")[0]?.d as { payload: { content: { blobUrl: string }[] }[] };
			return event.payload[0]?.content[0]?.blobUrl ?? "";
		});
		const [first = "", second = ""] = urls;
		expect(first).not.toBe(second);
		const got = await serve(r.userData, "dev1", first);
		expect(got.result.status).toBe(200);
		expect(got.result.headers).toContainEqual(["content-type", "image/jpeg"]);
		expect(Buffer.from(got.bin ?? []).toString("base64")).toBe(atThreshold);
		expect((await serve(r.userData, "dev2", first)).result.status).toBe(404);
		r.router.deliver("dev1", IPC_EVENTS.TAB_LIST_CHANGED, { tabs: false });
		expect(await r.blobs.count()).toBe(2);
		r.router.deliver("dev1", IPC_EVENTS.TAB_LIST_CHANGED, { tabs: [null, { tabId: 42 }] });
		expect((await serve(r.userData, "dev1", first)).result.status).toBe(404);
		expect((await serve(r.userData, "dev2", second)).result.status).toBe(200);
		r.blobs.releaseDevice("dev2");
		expect((await serve(r.userData, "dev2", second)).result.status).toBe(404);
	});
});
