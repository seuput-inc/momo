/**
 * Sharing a computer over Tailscale, end to end in one process: a host B and a device A (RemoteDevices each, real
 * sockets on 127.0.0.1, a fake Tailscale per computer; test-devices.ts).
 */
import { createHash } from "node:crypto";
import { EventEmitter } from "node:events";
import * as fs from "node:fs/promises";
import { type AddressInfo, connect, createServer, type Server, type Socket } from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { codedError, ipcErrorCode } from "../../shared/ipc-error-codes";
import { IPC_EVENTS, type RemoteState } from "../../shared/ipc-types";
import type { SessionSummary } from "../../shared/session-summary";
import { updateOwner } from "../app-update-test-rig";
import type { HostBotsUpdate } from "../bots";
import { hub } from "../core/hub";
import { CorePort } from "../core/ports";
import { core, stopCore } from "../core/process";
import { advanceCoreTimers, fakeCoreTimers, realCoreTimers } from "../core/test-clock";
import { PrefsStore } from "../prefs-store";
import { SidecarPool } from "../sidecar-pool";
import { removeWhenFree } from "../test-folders";
import { IPC_POLICY } from "../web/ipc-policy";
import {
	DEVICE_ORDER_EXCHANGE,
	MachineResourcesSchema,
	MOBILE_WEB_LINK_EVENT,
	MODELS_CHANGED_EVENT,
	OMP_UPDATE_EVENT,
	PORT_TUNNEL_EVENT,
	PREVIEW_RELAY_EVENT,
	SCHEDULES_EVENT,
	SESSIONS_CHANGED_EVENT,
	SESSIONS_DELETED_EVENT,
	SessionsDeletedParams,
	SUMMARIES_EVENT,
	TAB_EVENT,
} from "./app-protocol";
import { probeHost } from "./client";
import type { HostConnection } from "./host-server";
import { loadIdentity } from "./identity";
import { type Computer, DevicesRig, fakeTailnet, LOGIN, LOOPBACK, studioNode, until } from "./test-devices";
import { generateKeyPair } from "./test-legacy-peer";
import { hostStore, peerStore } from "./test-stores";
import { WAKE_CHECK_MS } from "./wire";

const rig = new DevicesRig();
const servers: Server[] = [];
const held: Socket[] = [];
const dirs: string[] = [];

afterEach(async () => {
	await realCoreTimers();
	await rig.dispose();
	for (const server of servers.splice(0)) server.close();
	for (const socket of held.splice(0)) socket.destroy();
	for (const dir of dirs.splice(0)) await removeWhenFree(dir);
});

async function rejectionCode(promise: Promise<unknown>): Promise<string | undefined> {
	try {
		await promise;
	} catch (error) {
		return ipcErrorCode(error);
	}
	throw new Error("expected a rejection");
}

function hold(port: number): Promise<void> {
	const server = createServer(socket => socket.destroy());
	servers.push(server);
	const { promise, resolve, reject } = Promise.withResolvers<void>();
	server.once("error", reject);
	server.listen(port, LOOPBACK, () => resolve());
	return promise;
}

function summary(sessionPath: string, status: SessionSummary["status"] = "running"): SessionSummary {
	return { sessionPath, tabId: "t1", cwd: "/s", kind: "agent", status, agents: [] };
}

/** What this computer's windows heard of session summaries, in order. */
function summariesPushed(computer: Computer): unknown[] {
	return computer.broadcasts
		.filter(entry => entry.channel === IPC_EVENTS.SESSION_SUMMARIES_CHANGED)
		.map(entry => entry.data);
}

/** Waits until the link handled every event emitted before: a change on a version nobody holds ends in one more read of the set. */
async function eventsHandled(a: Computer, b: Computer, conn: HostConnection): Promise<void> {
	const before = summariesPushed(a).length;
	b.services.call.mockImplementation(async (_peer, method) =>
		method === "sessions.summaries" ? { version: "marker.1", sessions: [] } : null,
	);
	conn.emit(SUMMARIES_EVENT, { base: "missed", version: "marker.2", set: [], remove: [] });
	await vi.waitFor(() => expect(summariesPushed(a).length).toBeGreaterThan(before));
}

describe("paired machine requests served on the core's host link", () => {
	async function paired(windowCreates = false) {
		const { a, b, hostId } = await rig.connected();
		await core().call("ipc.start", { policy: IPC_POLICY, userData: a.userData, windowCreates });
		const invoke = async (channel: string, ...args: unknown[]) =>
			(
				await core().call<{ value?: unknown }>("ipc.call", {
					channel,
					dir: "invoke",
					caller: { key: "w17", window: 17 },
					args,
				})
			).result.value;
		const request = (method: string, params: unknown) => a.devices.request(hostId, method, params);
		onTestFinished(() => {
			const forwarded = b.services.call.mock.calls.map(([, method]) => method);
			expect(
				forwarded.filter(name =>
					/^(launchProfile|macPermissions|host\.(desktop|resources|cliTools|ompUpdate|bridgeHealth|accountRotation|creditSpend|localEngines|models|modelSetup\.pick|stats))\./.test(
						name,
					),
				),
			).toEqual([]);
		});
		return { a, b, hostId, invoke, request };
	}

	it("reads the host's appearance, checks and downloads there, and refuses a manual image or local build", async () => {
		const { a, b, hostId, invoke, request } = await paired();
		a.prefs.set("language", "en");
		b.prefs.set("language", "ko");
		b.prefs.set("themeName", "dark");
		const info = { version: "1.0.0", mode: "manual" };
		const owner = await updateOwner(
			b.userData,
			q => (q === "lookup" ? { info, installer: { file: { size: 128 } } } : null),
			"manual",
		);
		try {
			const update = (action: string) => invoke("host-desktop:update", action, hostId);
			const desktop = { version: "0.1.0", appearance: { themeName: "dark", language: "ko" } };
			expect(await invoke("host-desktop:get", hostId)).toMatchObject(desktop);
			expect(await request("host.desktop.get", { device: "unknown" })).toMatchObject(desktop);
			expect(await update("check")).toMatchObject({ update: { ...info, state: "available" } });
			expect(await update("download")).toMatchObject({ update: { ...info, state: "downloaded" } });
			await expect(update("install")).rejects.toThrow("[update_not_ready]");
			await owner.call("stage", { ...info, state: "downloaded", mode: "relaunch", local: true });
			await expect(update("restart-now")).rejects.toThrow("[update_not_ready]");
		} finally {
			owner.close();
		}
	});

	it("scopes launch profiles and permission requests to the paired host", async () => {
		const { hostId, invoke, request } = await paired(true);
		const shell: unknown[] = [];
		const off = core().on("port", (data, _bin, generation) => {
			const { port, method, args, ask } = data as { port: number; method: string; args: unknown; ask: number };
			if (port !== 0) return;
			shell.push({ method, args });
			void core().call("ports.answer", { port, ask, ok: true, value: null }, { generation });
		});
		try {
			const cwd = "/workspace";
			const host = { cwd, device: hostId };
			const patch = { noRules: true };
			expect(await invoke("prefs:update-launch-profile", { ...host, patch })).toEqual(patch);
			expect(await invoke("prefs:get-launch-profile", host)).toEqual(patch);
			expect(await invoke("prefs:get-launch-profile", { cwd })).toEqual({});
			const ask = { permission: "microphone", paneOnly: true };
			await expect(request("macPermissions.request", { permission: "unknown" })).rejects.toThrow(
				"Unknown macOS permission",
			);
			expect(shell).toEqual([]);
			expect(await invoke("prefs:mac-permissions-status", { device: hostId })).toBeNull();
			expect(
				await request("macPermissions.request", { ...ask, device: "outside", agentDesktop: "outside" }),
			).toBeNull();
			expect(shell).toEqual(
				process.platform === "darwin"
					? [
							{ method: "macPermissions.status", args: {} },
							{ method: "macPermissions.request", args: ask },
						]
					: [],
			);
		} finally {
			off();
		}
	});

	it("shares a resource summary by default and includes usage only when requested", async () => {
		const { hostId, invoke, request } = await paired();
		const id = hub().nextId();
		const port = new CorePort({ workspaceFacts: () => ({ env: "MOMO_RESOURCE_USAGE_TEST_TAG" }) });
		await core().call("procs.resourcesIpcPort", { port: port.id });
		hub().open(id, "pool", {}, { item() {}, lost() {}, ask: () => ({}) });
		try {
			const summary = MachineResourcesSchema.parse(await request("host.resources.get", { cleanup: true }));
			expect(summary).toMatchObject({ sessions: 0 });
			expect(summary).not.toHaveProperty("usage");
			const full = MachineResourcesSchema.parse(
				await invoke("resources:read", { device: hostId, machine: true, detail: true }),
			);
			expect(full?.usage).toMatchObject({ sampledAtMs: full?.sampledAtMs, totalBytes: full?.momoBytes });
		} finally {
			hub().close(id);
			port.close();
		}
	});

	it("guards a busy host, postpones its countdown, and replies before the requested restart", async () => {
		const { b, hostId, invoke } = await paired();
		const owner = await updateOwner(b.userData, () => null);
		try {
			await core().call("clock.manual", { nowMs: 1000 });
			core().push("remote.devices.configure", { devices: await b.devices.coreInstance(), runningPeers: ["peer"] });
			const update = (action: string) => invoke("host-desktop:update", action, hostId);
			const release = { state: "downloaded", mode: "automatic", version: "1.0.0" };
			await owner.call("stage", release);
			await owner.call("tick", { facts: { enabled: true, resumes: true, busy: true } });
			expect(await owner.call("status")).toHaveProperty("restartAt");
			await expect(update("install")).rejects.toThrow("[host_busy]");
			expect(await update("postpone")).toMatchObject({ update: release });
			expect(await owner.call("status")).not.toHaveProperty("restartAt");
			await expect(update("restart-now")).rejects.toThrow("[host_busy]");
			await owner.call("tick", { facts: { enabled: true, resumes: true, busy: false } });
			expect(await update("restart-now")).toMatchObject({ update: { ...release, restartAt: expect.any(Number) } });
			await core().call("clock.advance", { ms: 499 });
			expect(await owner.call("status")).not.toHaveProperty("installing");
			await core().call("clock.advance", { ms: 1 });
			await vi.waitFor(async () => expect(await owner.call("status")).toMatchObject({ installing: true }));
		} finally {
			owner.close();
		}
	});

	it("runs the same preference effects on the host and leaves the viewer's profile alone", async () => {
		const { a, b, hostId, invoke, request } = await paired();
		const creditSpendApplied = vi.fn();
		const rotationApplied = vi.fn(() => true);
		const changed = vi.fn();
		const models = new CorePort({ rotationSupport: () => true, rotationApplied, creditSpendApplied });
		const prefs = new CorePort({ changed });
		const bridge = new CorePort({ getBridgeHealth: () => ({ results: [] }) });
		try {
			await core().call("models.ipcPort", { port: models.id });
			await core().call("prefs.ipcPort", { port: prefs.id, prefsFile: b.prefs.path, locale: "en" });
			await core().call("omp.bridgeHealthPort", { port: bridge.id });
			expect(await invoke("credit-spend:set", true, hostId)).toEqual({ enabled: true });
			expect(await invoke("credit-spend:get", hostId)).toEqual({ enabled: true });
			expect(await invoke("credit-spend:get")).toEqual({ enabled: false });
			expect(creditSpendApplied).toHaveBeenCalledOnce();
			expect(await invoke("account-rotation:set", "drain", hostId)).toEqual({ mode: "drain", evenSupported: true });
			expect(await invoke("account-rotation:get", hostId)).toMatchObject({ mode: "drain" });
			expect(rotationApplied).toHaveBeenCalledOnce();
			expect(await invoke("local-engines:set", false, hostId)).toEqual({ enabled: false });
			expect(await invoke("local-engines:get", hostId)).toEqual({ enabled: false });
			expect(await invoke("local-engines:get")).toEqual({ enabled: true });
			expect(await invoke("model-setup:pick-set", "p/model", hostId)).toEqual({ pick: "p/model" });
			await expect(request("host.modelSetup.pick.set", {})).rejects.toThrow("Invalid host.modelSetup.pick.set");
			expect(await invoke("model-setup:pick-get", hostId)).toEqual({ pick: "p/model" });
			expect(await invoke("model-setup:pick-get")).toEqual({ pick: null });
			expect(await invoke("model-setup:pick-set", null, hostId)).toEqual({ pick: null });
			await invoke("prefs:set", { key: "toolsAutoUpdate", value: false, device: hostId });
			expect(changed).toHaveBeenCalledOnce();
			b.prefs.invalidate("toolsAutoUpdate");
			expect(b.prefs.get("toolsAutoUpdate")).toBe(false);
			expect(a.prefs.has("toolsAutoUpdate")).toBe(false);
			expect(await request("host.bridgeHealth.get", {})).toEqual({ results: [] });
			expect(await request("host.stats.fetch", { path: "/report", device: "unknown" })).toMatchObject({
				unavailable: true,
				stopped: false,
			});
		} finally {
			bridge.close();
			prefs.close();
			models.close();
		}
	});

	it("answers an update request from the host's tools owner even when setup has no omp yet", async () => {
		const { b, hostId, invoke } = await paired();
		const id = hub().nextId();
		// No setup pass, scheduled installs or network checks. The updater has no installation to update.
		hub().open(
			id,
			"tools",
			{
				platform: "darwin",
				arch: "arm64",
				userData: b.userData,
				toolsDir: path.join(b.userData, "tools"),
				appVersion: "1.0.0",
				testedOmp: "19.2.0",
				automatic: false,
				manual: true,
				scheduled: { omp: false, cli: false, ext: false },
			},
			{ item() {}, ask: () => null, lost() {} },
		);
		try {
			const state = { installed: null, scheduled: false, tested: "19.2.0" };
			expect(await invoke("host-omp-update:get", hostId)).toMatchObject(state);
			expect(await invoke("host-omp-update:now", hostId)).toMatchObject(state);
		} finally {
			hub().close(id);
		}
	});

	it("refuses malformed machine writes and reads before the corresponding service runs", async () => {
		const { request } = await paired();
		const invalid: [string, object][] = [
			["launchProfile.get", { cwd: "relative" }],
			["launchProfile.update", { cwd: "/workspace", patch: 1 }],
			["macPermissions.request", { permission: "microphone", paneOnly: "yes" }],
			["host.resources.get", { detail: "yes" }],
			["host.desktop.update", { action: "quit" }],
			["host.accountRotation.set", { mode: "even" }],
			["host.creditSpend.set", { enabled: 1 }],
			["host.localEngines.set", { enabled: "false" }],
			["host.modelSetup.pick.set", { pick: "missing-provider" }],
			["host.models.upsert", { input: { id: "p", api: "api", baseUrl: "", models: [{}] } }],
			["host.models.delete", { id: "" }],
			["host.models.override", { provider: "p", modelId: "m", override: { thinking: { mode: "on", efforts: [] } } }],
			["host.stats.fetch", { path: "/report", params: { n: 1 } }],
			["host.cliTools.setAutoUpdate", { enabled: "yes" }],
			["host.cliTools.run", { action: "install" }],
			["host.cliTools.run", { action: "check", cli: "unknown" }],
			["host.cliTools.run", { action: "delete", cli: "codex" }],
		];
		for (const [method, params] of invalid) {
			await expect(request(method, params)).rejects.toThrow(`Invalid ${method} parameters`);
		}
	});
});

describe("computers of the tailnet", () => {
	it("restores only open windows' tailnet watches after the core exits", async () => {
		const { devices, userData } = await rig.computer("Laptop", fakeTailnet());
		const window = (id: number) =>
			Object.assign(new EventEmitter(), { webContents: { id, send: vi.fn() }, isDestroyed: () => false });
		const desktop = window(8);
		const page = window(-3);
		devices.trackTailnetWindows(id => [desktop, page].find(win => win.webContents.id === id));
		const process = core();
		const changes: unknown[] = [];
		const off = process.on("remote.devices.watchChanged", data => changes.push(data));
		try {
			await process.call("ipc.start", { userData, policy: IPC_POLICY });
			const watch = (id: number, on: boolean) =>
				process.call("ipc.call", {
					caller:
						id > 0
							? { key: `w${id}`, window: id }
							: { key: `c${id}`, window: id, connId: `c${id}`, deviceId: "phone" },
					channel: "remote:watch-tailnet",
					dir: "invoke",
					args: [on],
				});
			await watch(8, true);
			await watch(-3, true);
			await watch(-3, false);
			await watch(-3, true);
			expect(page.listenerCount("closed")).toBe(1);
			// A page gone before the watch reaches main gets released as well.
			await watch(-9, true);
			await vi.waitFor(() => expect(changes.at(-1)).toMatchObject({ watcher: -9, on: false }));
			desktop.emit("closed");
			await vi.waitFor(() => expect(changes.at(-1)).toMatchObject({ watcher: 8, on: false }));
			changes.length = 0;
			await stopCore();
			await vi.waitFor(() => expect(changes).toEqual([expect.objectContaining({ watcher: -3, on: true })]), {
				timeout: 10_000,
			});
			expect(page.listenerCount("closed")).toBe(1);
			page.emit("closed");
			await vi.waitFor(() => expect(changes.at(-1)).toMatchObject({ watcher: -3, on: false }));
			expect(page.listenerCount("closed")).toBe(0);
		} finally {
			off();
		}
	}, 20_000);

	it("reads the public state and today's quota directly from the core without a main IPC port", async () => {
		const userData = await fs.mkdtemp(path.join(os.tmpdir(), "momo-remote-state-"));
		dirs.push(userData);
		await peerStore(userData).put({
			deviceId: "laptop",
			name: "Laptop",
			staticPub: "A".repeat(43),
			nodeId: null,
			login: null,
			pairedAt: 1,
			limits: { requestsPerDay: 3 },
			usage: { day: "2001-01-01", requests: 8, tokens: 500 },
		});
		const computer = await rig.computer("Studio", fakeTailnet(), { userData });
		const { devices } = computer;
		const process = core();
		await process.call("ipc.start", { userData, policy: IPC_POLICY });
		// Hosted work still belongs to its disconnected device during the grace period.
		process.push("remote.devices.configure", { devices: await devices.coreInstance(), runningPeers: ["laptop"] });
		await until(computer, state => state.host.usedBy.includes("Laptop"));
		expect(devices.reserveModelRequest("laptop", "first").ok).toBe(true);
		const { result } = await process.call<{ value: ReturnType<typeof devices.state> }>("ipc.call", {
			caller: { key: "w1", window: 1 },
			channel: "remote:get-state",
			dir: "invoke",
			args: [],
		});
		expect(result.value).toEqual(devices.state());
		expect(result.value.host.peers).toEqual([
			{
				deviceId: "laptop",
				name: "Laptop",
				login: null,
				online: false,
				appVersion: null,
				lastSeenAt: null,
				limits: { requestsPerDay: 3 },
				usage: { requests: 1, tokens: 0 },
			},
		]);
	});

	it("applies peer changes locally and forgets a removed host's bots after its earlier mirror writes", async () => {
		const userData = await fs.mkdtemp(path.join(os.tmpdir(), "momo-remote-settings-"));
		dirs.push(userData);
		const record = { deviceId: "studio", name: "Studio", staticPub: "A".repeat(43), nodeId: "nSTUDIO", pairedAt: 1 };
		await hostStore(userData).put({ ...record, addresses: [] });
		await peerStore(userData).put({ ...record, login: LOGIN });
		const writing = Promise.withResolvers<{ applied: boolean }>();
		const remote = vi.fn((_update: HostBotsUpdate) => writing.promise);
		const a = await rig.computer("Laptop", fakeTailnet(), { userData, bots: () => ({ remote, roomPost: vi.fn() }) });
		const process = core();
		await process.call("ipc.start", { userData, policy: IPC_POLICY });
		const invoke = async (channel: string, arg: unknown) => {
			const reply = await process.call<{ value: RemoteState }>("ipc.call", {
				caller: { key: "w1", window: 1 },
				channel,
				dir: "invoke",
				args: [arg],
			});
			return reply.result.value;
		};
		const limited = await invoke("remote:set-peer-limits", { deviceId: "studio", limits: { requestsPerDay: 5 } });
		expect(limited.host.peers[0]?.limits).toEqual({ requestsPerDay: 5 });
		expect(a.services.observeBotHomes).toHaveBeenCalledWith("studio");
		expect((await invoke("remote:revoke-peer", "studio")).host.peers).toEqual([]);
		expect(a.services.dropPeer).toHaveBeenCalledWith("studio");

		try {
			// The core removes the record itself (no main port); main forgets the mirror on its `hostRemoved`.
			expect((await invoke("remote:remove-host", "studio")).hosts).toEqual([]);
			expect(await hostStore(userData).get("studio")).toBeUndefined();
			await vi.waitFor(() =>
				expect(remote).toHaveBeenCalledWith(expect.objectContaining({ device: "studio", forget: true })),
			);
			// Nothing about the host reaches the mirror after its forget.
			const forStudio = remote.mock.calls.map(([update]) => update).filter(update => update.device === "studio");
			expect(forStudio.at(-1)).toMatchObject({ forget: true });
			expect(a.broadcasts).toContainEqual({ channel: IPC_EVENTS.SESSIONS_CHANGED, data: { device: "studio" } });
		} finally {
			writing.resolve({ applied: true });
		}
	});

	it("lists the host, connects to it without a code, and marks it connected", async () => {
		const { a, b } = await rig.pair();
		const [listed] = await a.devices.watchTailnet(1, true);
		expect(listed).toEqual({
			nodeId: "nSTUDIO",
			name: "Studio",
			login: LOGIN,
			state: "available",
			refusal: null,
			deviceId: expect.any(String),
			connected: false,
		});
		const view = await a.devices.connect("nSTUDIO");
		await until(a, state => state.hosts[0]?.state === "online");
		const peers = (await until(b, state => state.host.peers[0]?.online === true)).host.peers;
		// Each side names the Momo version the other runs, from its hello.
		expect(peers).toMatchObject([{ name: "Laptop", login: LOGIN, appVersion: "1.0.0" }]);
		expect(a.devices.state().hosts[0]?.appVersion).toBe("1.0.0");
		expect(a.devices.state().appVersion).toBe("1.0.0");
		expect(view.name).toBe("Studio");
		expect(a.tailnet.pushed).toMatchObject([{ nodeId: "nSTUDIO", connected: true }]);

		// Offline, the host's last hello no longer says what it runs: it may update before it comes back.
		await b.devices.setHostEnabled(false);
		const offline = await until(a, state => state.hosts[0]?.state !== "online");
		expect(offline.hosts[0]?.appVersion).toBeUndefined();
	});

	it("never probes a phone, an offline node, or this computer itself", async () => {
		const { a } = await rig.pair();
		a.fake.peers.push(studioNode({ nodeId: "nPHONE", os: "iOS" }), studioNode({ nodeId: "nOFF", online: false }));
		const listed = await a.devices.watchTailnet(1, true);
		expect(listed.map(computer => computer.nodeId)).toEqual(["nSTUDIO"]);
	});

	it("shows a host that refuses this device's login, and refuses the connection with the reason", async () => {
		const { a, b } = await rig.pair();
		b.allowed.splice(0, 1, "someone-else@example.com");
		const [listed] = await a.devices.watchTailnet(1, true);
		expect(listed).toMatchObject({ state: "refused", refusal: "not_allowed", deviceId: null });
		expect(await rejectionCode(a.devices.connect("nSTUDIO"))).toBe("remote_not_allowed");
		expect(b.devices.state().host.peers).toEqual([]);
	});

	it("asks the host's person about a new device when the one approval switch (Mobile web's) is on, and refuses a declined one", async () => {
		const { a, b } = await rig.pair();
		b.prefs.set("mobileWeb.confirmNewDevices", true);
		b.confirm.answer = false;
		expect(await rejectionCode(a.devices.connect("nSTUDIO"))).toBe("remote_declined");
		expect(b.confirm.asked).toEqual(["Laptop"]);
		expect(b.devices.state().host.peers).toEqual([]);
	});
});

describe("connecting again to a host already paired", () => {
	it("moves the host's open tabs onto the new link: re-attached, commands and the host's events reach them, and they leave it on dispose", async () => {
		const { a, b, hostId } = await rig.connected();
		const conns: HostConnection[] = [];
		const methods: string[] = [];
		b.services.call.mockImplementation(async (_peer, method, _params, conn) => {
			methods.push(method as string);
			if (method === "tab.open") {
				conns.push(conn as HostConnection);
				return { cwd: "/work", kind: "agent", attached: conns.length > 1 };
			}
			if (method === "tab.command")
				return { type: "response", command: "get_state", success: true, data: { ok: conns.length } };
			return {};
		});
		const ready = (conn: HostConnection) =>
			conn.emit(TAB_EVENT, {
				rtab: "t1",
				name: "status",
				arg: { status: "ready", statusPayload: {}, processAlive: true, cwd: "/work", kind: "agent", omp: "omp-1" },
			});
		const tab = a.devices.createSidecar(hostId, "t1", "/work", "agent", true);
		const statuses: string[] = [];
		tab.on("status", ({ status }: { status: string }) => statuses.push(status));
		tab.start();
		await vi.waitFor(() => expect(methods).toContain("tab.start"));
		ready(conns[0] as HostConnection);
		await vi.waitFor(() => expect(tab.status).toBe("ready"));

		await a.devices.connect("nSTUDIO");
		// The tab re-attaches over the new link: a second `tab.open`, on the new connection.
		await vi.waitFor(() => expect(conns).toHaveLength(2));
		expect(conns[1]).not.toBe(conns[0]);
		expect(tab.offline).toBe(false);
		ready(conns[1] as HostConnection);
		await vi.waitFor(() => expect(tab.status).toBe("ready"));
		expect(statuses).not.toContain("error");
		await expect(tab.rpcClient?.command({ type: "get_state" })).resolves.toMatchObject({ data: { ok: 2 } });

		// Its close goes over the new link too.
		tab.dispose();
		await vi.waitFor(() =>
			expect(b.services.call.mock.calls.find(call => call[1] === "tab.close")?.[3]).toBe(conns[1]),
		);
	});
});

describe("shared sidebar device order", () => {
	it("exchanges offline edits on reconnect and follows a host edit over that same one-way link", async () => {
		const { a, b, hostId } = await rig.connected();
		const clientId = a.devices.deviceId;
		await b.devices.setHostEnabled(false);
		await until(a, state => state.hosts[0]?.state !== "online");
		await a.setOrder([hostId, "local"]);

		// B learns A's order while A is only an inbound peer, not a section on B's sidebar.
		await b.devices.setHostEnabled(true);
		await until(b, state => state.deviceSectionOrder?.[0] === "local");
		expect(b.devices.state().deviceSectionOrder).toEqual(["local"]);

		// B now also pairs A. It can render the retained position without another reorder.
		a.fake.whois.set(LOOPBACK, { nodeId: "nSTUDIO", nodeName: "studio", login: LOGIN });
		b.fake.peers.push(studioNode({ nodeId: "nLAPTOP", name: "laptop" }));
		await a.devices.setHostEnabled(true);
		await b.devices.connect("nLAPTOP");
		await until(b, state => state.hosts[0]?.state === "online");
		expect(b.devices.state().deviceSectionOrder).toEqual(["local", clientId]);
		await a.devices.setHostEnabled(false);
		await until(b, state => state.hosts[0]?.state !== "online");
		await b.setOrder([clientId, "local"]);
		await until(a, state => state.deviceSectionOrder?.[0] === "local");
		expect(a.devices.state().deviceSectionOrder).toEqual(["local", hostId]);
	}, 20_000);

	it("stores the order in its file before spreading it; after core restart it restores the stored rows", async () => {
		const { a, b, hostId } = await rig.connected();
		await expect(b.setOrder("not an order")).rejects.toThrow(/Invalid device section order/);
		expect(b.order.has("rows")).toBe(false);
		await b.setOrder(["local"]);
		await until(a, state => state.deviceSectionOrder?.[0] === hostId);
		const before = await a.devices.request(hostId, DEVICE_ORDER_EXCHANGE, []);
		expect(before).toEqual(b.order.get("rows"));
		await stopCore();
		await until(a, state => state.hosts[0]?.state === "online", 30_000);
		expect(await a.devices.request(hostId, DEVICE_ORDER_EXCHANGE, [])).toEqual(before);
		expect(b.devices.state().deviceSectionOrder).toEqual(["local"]);
	}, 60_000);

	it("imports legacy ranks only when the store has no rows, not when its rows are malformed", async () => {
		const seedPrefs = { sidebarFolds: { deviceOrder: ["local"] } };
		const first = await rig.computer("first", fakeTailnet(), { seedPrefs });
		expect(first.devices.state().deviceSectionOrder).toEqual(["local"]);
		expect(first.order.get("rows")).toEqual([[expect.any(String), 0, 0, expect.any(String)]]);
		const userData = await fs.mkdtemp(path.join(os.tmpdir(), "momo-devices-"));
		dirs.push(userData);
		const malformed = new PrefsStore(path.join(userData, "sidebar-device-order.json"));
		malformed.set("rows", "invalid");
		const second = await rig.computer("second", fakeTailnet(), { seedPrefs, userData });
		expect(second.devices.state().deviceSectionOrder).toEqual([]);
		expect(malformed.get("rows")).toBe("invalid");
	});

	it("refuses order exchange when a connected device's login loses access", async () => {
		const { a, b, hostId } = await rig.connected();
		b.allowed.splice(0, 1, "other@example.com");
		await expect(a.devices.request(hostId, DEVICE_ORDER_EXCHANGE, [])).rejects.toThrow(/remote_blocked/);
	});
});

describe("blocking", () => {
	it("blocks the device's node: it drops, is refused, and connects again once unblocked", async () => {
		const { a, b } = await rig.connected();
		const peerId = b.devices.state().host.peers[0]?.deviceId ?? "";
		await b.devices.blockPeer(peerId);
		expect(b.blocks.list()).toMatchObject([{ id: "node:nLAPTOP", scope: "node", tailscaleLogin: LOGIN }]);
		expect(b.devices.state().host.peers).toEqual([]);
		await until(a, state => state.hosts[0]?.state !== "online");
		expect((await a.devices.watchTailnet(1, true))[0]).toMatchObject({ state: "refused", refusal: "blocked" });

		b.blocks.remove("node:nLAPTOP");
		await a.devices.connect("nSTUDIO");
		await until(a, state => state.hosts[0]?.state === "online");
		await until(b, state => state.host.peers[0]?.online === true);
	});
});

describe("ports", () => {
	it("finds a host that took the next port when the first was busy", async () => {
		const port = await rig.pickPort();
		await hold(port);
		const b = await rig.computer(
			"Studio",
			fakeTailnet({ whois: new Map([[LOOPBACK, { nodeId: "nLAPTOP", nodeName: "laptop", login: LOGIN }]]) }),
		);
		await b.devices.setHostEnabled(true);
		// A successor of its list (another process may hold the next one too).
		expect(b.devices.state().host.port).toBeGreaterThan(port);
		const a = await rig.computer("Laptop", fakeTailnet({ peers: [studioNode()] }));
		expect((await a.devices.watchTailnet(1, true))[0]?.state).toBe("available");
		await a.devices.connect("nSTUDIO");
		await until(a, state => state.hosts[0]?.state === "online");
	});

	it("says which ports are taken instead of listening somewhere a device would not look", async () => {
		const port = await rig.pickPort();
		const held = [port, port + 1, port + 2, port + 3, port + 4];
		try {
			for (const busy of held) await hold(busy);
		} catch {
			return; // Another process holds one of them: nothing to check on this run.
		}
		const b = await rig.computer("Studio", fakeTailnet());
		const state = await b.devices.setHostEnabled(true);
		expect(state.host.port).toBeNull();
		expect(state.host.listenError).toEqual({ code: "port_in_use", ports: held });
	});
});

describe("two computers that use each other as hosts", () => {
	/**
	 * Both apps restart together (an update on each): every link drops, then both listen again and each dials the
	 * other. `gateMs` makes each host's gate (its `whois`) that slow, as on a loaded runner.
	 */
	async function reconnectBothWays(gateMs = 0) {
		await rig.pickPort();
		const lines: { message: string; details: Record<string, unknown> }[] = [];
		const logLink = (message: string, details: Record<string, unknown>) => lines.push({ message, details });
		const studioTailnet = fakeTailnet({
			peers: [studioNode({ nodeId: "nLAPTOP", name: "laptop" })],
			whois: new Map([[LOOPBACK, { nodeId: "nLAPTOP", nodeName: "laptop", login: LOGIN }]]),
		});
		const laptopTailnet = fakeTailnet({
			peers: [studioNode()],
			whois: new Map([[LOOPBACK, { nodeId: "nSTUDIO", nodeName: "studio", login: LOGIN }]]),
		});
		const b = await rig.computer("Studio", studioTailnet, { logLink });
		const a = await rig.computer("Laptop", laptopTailnet, { logLink });
		for (const c of [a, b]) {
			c.devices.start();
			await c.devices.setHostEnabled(true);
			await until(c, state => state.host.port !== null);
		}
		await a.devices.connect("nSTUDIO");
		await b.devices.connect("nLAPTOP");
		await until(a, state => state.hosts[0]?.state === "online");
		await until(b, state => state.hosts[0]?.state === "online");

		await Promise.all([a.devices.setHostEnabled(false), b.devices.setHostEnabled(false)]);
		await until(a, state => state.hosts[0]?.state !== "online");
		await until(b, state => state.hosts[0]?.state !== "online");
		studioTailnet.whoisDelayMs = laptopTailnet.whoisDelayMs = gateMs;
		const reopened = lines.length;
		await Promise.all([a.devices.setHostEnabled(true), b.devices.setHostEnabled(true)]);
		await until(a, state => state.hosts[0]?.state === "online", 10_000);
		await until(b, state => state.hosts[0]?.state === "online", 10_000);
		const settled = lines.length;
		await new Promise(resolve => setTimeout(resolve, 3_000));

		expect(a.devices.state().hosts[0]?.state).toBe("online");
		expect(b.devices.state().hosts[0]?.state).toBe("online");
		expect(lines.slice(settled).filter(line => line.message === "down" || line.message === "attempt")).toEqual([]);
		const attempts = lines.slice(reopened).filter(line => line.message === "attempt");
		for (const attempt of attempts) expect(["backoff", "peer"]).toContain(attempt.details.trigger);
	}

	it("reconnect to each other at once and stay connected", async () => {
		await reconnectBothWays();
	}, 20_000);

	it("a host whose gate takes longer than the stale step still ends connected both ways, any rerun a `peer` one", async () => {
		// The slow gate holds each handshake past the stale step. Whether the other's link opens in that time (and a
		// dial runs again) is a race of the two computers' backoffs; either way the rule above holds.
		await reconnectBothWays(1_200);
	}, 30_000);
});

describe("two apps on one address that took each other's ports", () => {
	it("dial the host on its new port: this computer's own host on the old one is not the host's answer", async () => {
		// Two apps on the rig's loopback restart in the other order and each takes the port the other had. Each one's
		// first dial then reaches its own host, which holds the other's node pinned and refuses it `key_mismatch`.
		await rig.pickPort();
		const b = await rig.computer(
			"Studio",
			fakeTailnet({
				peers: [studioNode({ nodeId: "nLAPTOP", name: "laptop" })],
				whois: new Map([[LOOPBACK, { nodeId: "nLAPTOP", nodeName: "laptop", login: LOGIN }]]),
			}),
		);
		const a = await rig.computer(
			"Laptop",
			fakeTailnet({
				peers: [studioNode()],
				whois: new Map([[LOOPBACK, { nodeId: "nSTUDIO", nodeName: "studio", login: LOGIN }]]),
			}),
		);
		for (const c of [b, a]) {
			c.devices.start();
			await c.devices.setHostEnabled(true);
			await until(c, state => state.host.port !== null);
		}
		const first = { studio: b.devices.state().host.port, laptop: a.devices.state().host.port };
		await a.devices.connect("nSTUDIO");
		await b.devices.connect("nLAPTOP");
		await until(a, state => state.hosts[0]?.state === "online");
		await until(b, state => state.hosts[0]?.state === "online");

		await Promise.all([a.devices.setHostEnabled(false), b.devices.setHostEnabled(false)]);
		await until(a, state => state.hosts[0]?.state !== "online");
		await until(b, state => state.hosts[0]?.state !== "online");
		await a.devices.setHostEnabled(true);
		await until(a, state => state.host.port !== null);
		await b.devices.setHostEnabled(true);
		await until(b, state => state.host.port !== null);
		expect({ studio: b.devices.state().host.port, laptop: a.devices.state().host.port }).toEqual({
			studio: first.laptop,
			laptop: first.studio,
		});
		await until(a, state => state.hosts[0]?.state === "online");
		await until(b, state => state.hosts[0]?.state === "online");
	}, 20_000);
});

describe("a host link after the computer wakes or the network returns", () => {
	/** A relay a test can silence: both directions drop every byte but the connections stay open, as a dead path does. */
	async function silenceableRelay(target: number): Promise<{ port: number; silence: { on: boolean } }> {
		const silence = { on: false };
		const server = createServer(inbound => {
			const outbound = connect({ host: LOOPBACK, port: target });
			held.push(inbound, outbound);
			inbound.on("data", chunk => {
				if (!silence.on) outbound.write(chunk);
			});
			outbound.on("data", chunk => {
				if (!silence.on) inbound.write(chunk);
			});
			inbound.on("close", () => outbound.destroy());
			outbound.on("close", () => inbound.destroy());
			inbound.on("error", () => {});
			outbound.on("error", () => {});
		});
		servers.push(server);
		const { promise, resolve } = Promise.withResolvers<void>();
		server.listen(0, LOOPBACK, () => resolve());
		await promise;
		return { port: (server.address() as AddressInfo).port, silence };
	}

	it("a wake drops a silent link within the wake check, so the host shows offline and is dialed again", async () => {
		const hostPort = await rig.pickPort();
		const b = await rig.computer(
			"Studio",
			fakeTailnet({ whois: new Map([[LOOPBACK, { nodeId: "nLAPTOP", nodeName: "laptop", login: LOGIN }]]) }),
		);
		b.devices.start();
		await b.devices.setHostEnabled(true);
		await until(b, state => state.host.port !== null);
		const relay = await silenceableRelay(hostPort);
		process.env.MOMO_REMOTE_PORT = String(relay.port);
		const a = await rig.computer("Laptop", fakeTailnet({ peers: [studioNode()] }));
		a.devices.start();
		await a.devices.connect("nSTUDIO");
		await until(a, state => state.hosts[0]?.state === "online");
		await fakeCoreTimers(["setTimeout", "clearTimeout", "setInterval", "clearInterval", "Date"]);
		relay.silence.on = true;

		a.devices.wake("resume");
		// The check runs in the core on its own clock; this side's clock moves by the same window.
		await advanceCoreTimers(WAKE_CHECK_MS);

		await until(a, state => state.hosts[0]?.state !== "online");
	});

	it("the tailnet poll wakes a link at once when its host's node comes back online", async () => {
		const { a, b } = await rig.connected();
		await fakeCoreTimers(["setTimeout", "clearTimeout", "setInterval", "clearInterval", "Date"]);
		await b.devices.setHostEnabled(false);
		await until(a, state => state.hosts[0]?.state === "offline");
		const node = a.fake.peers[0];
		if (!node) throw new Error("expected the host's node");
		node.online = false;
		await a.devices.pollTailnet();

		await b.devices.setHostEnabled(true);
		node.online = true;
		await a.devices.pollTailnet();

		// The retry timer is frozen: only the poll's wake can have started this attempt.
		expect(a.devices.state().hosts[0]?.state).not.toBe("offline");
		await until(a, state => state.hosts[0]?.state === "online");
	});

	it("a host that lost and regained its addresses listens again while a device stays connected", async () => {
		const { a, b } = await rig.connected();
		// A status read that finds Tailscale stopped, or gets no answer, leaves the host no address to listen on.
		b.fake.phase = "not-running";
		await b.devices.pollTailnet();
		expect(b.devices.state().host.port).toBeNull();

		b.fake.phase = "ready";
		await b.devices.pollTailnet();

		const port = b.devices.state().host.port;
		expect(port).not.toBeNull();
		expect((await probeHost(`${LOOPBACK}:${port}`)).ok).toBe(true);
		expect(a.devices.state().hosts[0]?.state).toBe("online");
	});
});

describe("a request the host does not answer in time", () => {
	it("fails as remote_timeout, which a caller tells from the host's own refusal (F02 release review, blocker 6)", async () => {
		const { a, b, hostId } = await rig.connected();
		b.services.call.mockImplementation(async (_peer, method) =>
			method === "test.slow" ? Promise.withResolvers<never>().promise : null,
		);
		await expect(a.devices.request(hostId, "test.slow", {}, 50)).rejects.toThrow(/^\[remote_timeout\] /);
	});
});

describe("after the core process ended", () => {
	it("listens as a host again and links to its host again, requests going through", async () => {
		const { a, b, hostId } = await rig.connected();
		// A crash looks the same as a stop: the devices instances, the host's listener and every client's loop go with it.
		await stopCore();
		expect(a.devices.state().hosts[0]?.state).not.toBe("online");
		expect(b.devices.state().host.port).toBeNull();

		await until(b, state => state.host.port !== null, 30_000);
		await until(a, state => state.hosts[0]?.state === "online", 30_000);
		await until(b, state => state.host.peers[0]?.online === true, 30_000);
		b.services.call.mockImplementation(async (_peer, method) => (method === "test.echo" ? { echoed: true } : null));
		expect(await a.devices.request(hostId, "test.echo", {})).toEqual({ echoed: true });
		// The host's own state kept what it was told: still sharing, still named.
		expect(b.devices.state().host).toMatchObject({ enabled: true, name: "Studio" });
	}, 60_000);
});

describe("code-paired computers", () => {
	it("keeps a host found on the tailnet, forgets the rest once, and binds a code-paired device on first contact", async () => {
		const port = await rig.pickPort();
		const bDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-legacy-b-"));
		const aDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-legacy-a-"));
		dirs.push(bDir, aDir);
		const hostIdentity = await loadIdentity(bDir);
		const deviceIdentity = await loadIdentity(aDir);
		await peerStore(bDir).put({
			deviceId: deviceIdentity.deviceId,
			name: "Laptop",
			staticPub: deviceIdentity.publicKey,
			nodeId: null,
			login: null,
			pairedAt: 1,
			limits: { requestsPerDay: 9 },
		});
		const hosts = hostStore(aDir);
		const legacy = { staticPub: hostIdentity.publicKey, nodeId: null, pairedAt: 1 };
		await hosts.put({
			...legacy,
			deviceId: hostIdentity.deviceId,
			name: "Studio",
			addresses: [`${LOOPBACK}:${port}`],
		});
		await hosts.put({ ...legacy, deviceId: "gone", name: "Old desk", addresses: ["192.168.1.20:47821"] });

		const b = await rig.computer(
			"Studio",
			fakeTailnet({ whois: new Map([[LOOPBACK, { nodeId: "nLAPTOP", nodeName: "laptop", login: LOGIN }]]) }),
			{ userData: bDir },
		);
		await b.devices.setHostEnabled(true);
		const a = await rig.computer("Laptop", fakeTailnet({ peers: [studioNode()] }), { userData: aDir });
		a.devices.start();

		const state = await until(a, next => next.hosts.length === 1 && next.hosts[0]?.state === "online");
		expect(state.forgotten).toEqual(["Old desk"]);
		expect((await hostStore(aDir).get(hostIdentity.deviceId))?.nodeId).toBe("nSTUDIO");
		const peers = (await until(b, next => next.host.peers[0]?.online === true)).host.peers;
		expect(await peerStore(bDir).get(deviceIdentity.deviceId)).toMatchObject({ nodeId: "nLAPTOP", login: LOGIN });
		expect(peers[0]?.limits).toEqual({ requestsPerDay: 9 });

		await a.naming("dismissForgotten");
		expect(a.devices.state().forgotten).toEqual([]);
		expect(a.prefs.get("remote.forgottenHosts")).toEqual([]);
	});

	it("keeps a host code pairing stored by its LAN address and old ports, and reaches it at its tailnet address", async () => {
		// The real case: the Mac stored only `192.168.0.2:54155` and `:56613` (LAN address, ephemeral ports of the old
		// fallback); after a reboot the PC listens on its tailnet address and the usual port, and Tailscale reports the
		// LAN address only as the node's endpoint (`CurAddr`), never among its TailscaleIPs.
		await rig.pickPort();
		const bDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-legacy-b-"));
		const aDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-legacy-a-"));
		dirs.push(bDir, aDir);
		const hostIdentity = await loadIdentity(bDir);
		const deviceIdentity = await loadIdentity(aDir);
		await peerStore(bDir).put({
			deviceId: deviceIdentity.deviceId,
			name: "Laptop",
			staticPub: deviceIdentity.publicKey,
			nodeId: null,
			login: null,
			pairedAt: 1,
		});
		const hosts = hostStore(aDir);
		const legacy = { staticPub: generateKeyPair().publicKey, nodeId: null, pairedAt: 1, addresses: [] };
		await hosts.put({
			deviceId: hostIdentity.deviceId,
			name: "Office PC",
			staticPub: hostIdentity.publicKey,
			nodeId: null,
			addresses: ["192.168.0.2:54155", "192.168.0.2:56613"],
			pairedAt: 1,
		});
		// Found by its announced name only (case aside); its key is checked at its first connection.
		await hosts.put({ ...legacy, deviceId: "named", name: "DESKTOP-91ID999" });

		const b = await rig.computer(
			"Office PC",
			fakeTailnet({ whois: new Map([[LOOPBACK, { nodeId: "nLAPTOP", nodeName: "laptop", login: LOGIN }]]) }),
			{ userData: bDir },
		);
		await b.devices.setHostEnabled(true);
		const a = await rig.computer(
			"Laptop",
			fakeTailnet({
				peers: [
					studioNode({ nodeId: "nPC", name: "office", endpoints: ["192.168.0.2"] }),
					studioNode({ nodeId: "nNAMED", name: "desktop-91id999", ips: ["100.64.0.77"] }),
				],
			}),
			{ userData: aDir },
		);
		a.devices.start();

		await until(a, next => next.hosts.find(host => host.deviceId === hostIdentity.deviceId)?.state === "online");
		expect(a.devices.state().forgotten).toEqual([]);
		const kept = hostStore(aDir);
		expect(await kept.get(hostIdentity.deviceId)).toMatchObject({ nodeId: "nPC" });
		expect((await kept.get(hostIdentity.deviceId))?.addresses[0]).toMatch(/^127\.0\.0\.1:\d+$/);
		expect((await kept.get("named"))?.nodeId).toBe("nNAMED");
	});
});

describe("sharing across a relaunch", () => {
	const hostTailnet = () =>
		fakeTailnet({ whois: new Map([[LOOPBACK, { nodeId: "nLAPTOP", nodeName: "laptop", login: LOGIN }]]) });
	const stored = async (userData: string) =>
		new PrefsStore(path.join(userData, "prefs.json")).get("remote.hostEnabled");

	it("serves the Settings switch in the core and releases the hosted work when sharing turns off", async () => {
		const port = await rig.pickPort();
		const b = await rig.computer("Studio", hostTailnet());
		const process = core();
		await process.call("ipc.start", { userData: b.userData, policy: IPC_POLICY });
		const set = async (enabled: boolean) => {
			const { result } = await process.call<{ value: RemoteState }>("ipc.call", {
				caller: { key: "w1", window: 1 },
				channel: "remote:set-host-enabled",
				dir: "invoke",
				args: [enabled],
			});
			return result.value;
		};
		expect((await set(true)).host).toMatchObject({ enabled: true, port });
		expect((await probeHost(`${LOOPBACK}:${port}`)).ok).toBe(true);
		expect((await set(false)).host).toMatchObject({ enabled: false, port: null });
		expect(b.services.disposeAll).toHaveBeenCalledTimes(1);
		expect(await stored(b.userData)).toBe(false);
	});

	it("stays on when the app quits or updates with sharing on: dispose stops the host but keeps the switch", async () => {
		const { b } = await rig.connected();
		await b.devices.dispose();
		expect(await stored(b.userData)).toBe(true);

		const again = await rig.computer("Studio", hostTailnet(), { userData: b.userData });
		again.devices.start();
		expect(again.devices.state().host.enabled).toBe(true);
		await until(again, state => state.host.port !== null);
	});

	it("stays off after a relaunch once turned off in settings", async () => {
		const { b } = await rig.pair();
		await b.devices.setHostEnabled(false);
		await b.devices.dispose();
		expect(await stored(b.userData)).toBe(false);

		const again = await rig.computer("Studio", hostTailnet(), { userData: b.userData });
		expect(again.devices.state().host.enabled).toBe(false);
	});
});

describe("Tailscale's side", () => {
	it("reports Tailscale missing or signed out, and a host listens nowhere then", async () => {
		const b = await rig.computer("Studio", fakeTailnet({ phase: "needs-login" }));
		b.devices.start();
		await until(b, state => state.tailnet === "needs-login");
		const state = await b.devices.setHostEnabled(true);
		expect(state.host.port).toBeNull();
		expect(state.host.listenError).toBeNull();
		expect(await rejectionCode(b.devices.connect("nSTUDIO"))).toBe("remote_tailscale_off");
	});
});

describe("the tabs a host keeps for this device", () => {
	const KEPT = {
		rtab: "lost",
		formerRtabs: ["older"],
		sessionPath: "/host/sessions/lost.jsonl",
		cwd: "/host/work",
		kind: "agent",
		state: "running",
	} as const;

	it("asks the host with `tabs.kept` and reads its answer, ignoring an entry it cannot read", async () => {
		const { a, b, hostId } = await rig.connected();
		b.services.call.mockImplementation(async (_peer, method) =>
			method === "tabs.kept" ? { tabs: [KEPT, { rtab: "no-session" }] } : null,
		);
		expect(await a.devices.keptTabs(hostId)).toEqual([KEPT]);
		expect(b.services.call.mock.calls.some(call => call[1] === "tabs.kept")).toBe(true);
	});

	it("hears the sessions the host deletes as it deletes them, and reads which of its tabs' sessions it deleted as the link comes up", async () => {
		const held = vi.fn(() => ["/s/gone.jsonl", "/s/kept.jsonl"]);
		const { a, b } = await rig.pair({}, { heldSessions: held });
		const heard: Array<[string, string[], unknown?]> = [];
		a.devices.onHostSessionsDeleted((host, paths, backend) =>
			heard.push(backend ? [host, paths, backend] : [host, paths]),
		);
		b.services.call.mockImplementation(async (_peer, method, params) =>
			method === "sessions.deleted"
				? { paths: [...SessionsDeletedParams.parse(params).paths.filter(path => path.includes("gone")), 7, ""] }
				: null,
		);
		// The core's link client asks main which paths its tabs hold and the host which of them it deleted.
		const { deviceId: hostId } = await a.devices.connect("nSTUDIO");
		await vi.waitFor(() => expect(heard).toEqual([[hostId, ["/s/gone.jsonl"]]]));
		expect(held).toHaveBeenCalledWith(hostId);
		const conn = b.services.call.mock.calls.find(call => call[1] === "sessions.deleted")?.[3] as HostConnection;
		conn.emit(SESSIONS_DELETED_EVENT, { paths: ["/s/a.jsonl", 7, "/s/b.jsonl"] });
		conn.emit(SESSIONS_DELETED_EVENT, { paths: [] });
		conn.emit(SESSIONS_DELETED_EVENT, "not a list");
		// A native session's delete names its backend: the device's tombstone blocks only that backend's session.
		const codex = { kind: "provider_cli", provider: "codex" };
		conn.emit(SESSIONS_DELETED_EVENT, { paths: ["native-id"], backend: codex });
		conn.emit(SESSIONS_DELETED_EVENT, { paths: ["omp-id"], backend: { kind: "omp" } });
		await vi.waitFor(() =>
			expect(heard).toEqual([
				[hostId, ["/s/gone.jsonl"]],
				[hostId, ["/s/a.jsonl", "/s/b.jsonl"]],
				[hostId, ["native-id"], codex],
				[hostId, ["omp-id"]],
			]),
		);
	});

	it("ignores a host that does not know `sessions.deleted` (an older Momo) and logs one that fails it", async () => {
		const lines: string[] = [];
		const { a, b } = await rig.pair(
			{},
			{ heldSessions: () => ["/s/a.jsonl"], logLink: message => lines.push(message) },
		);
		const heard: string[][] = [];
		a.devices.onHostSessionsDeleted((_host, paths) => heard.push(paths));
		let refusal: "unsupported" | "remote_protocol" = "unsupported";
		b.services.call.mockImplementation(async (_peer, method) => {
			if (method === "sessions.deleted") throw codedError(refusal, "Unknown method sessions.deleted");
			return null;
		});
		const asked = () => b.services.call.mock.calls.filter(call => call[1] === "sessions.deleted").length;
		await a.devices.connect("nSTUDIO");
		await vi.waitFor(() => expect(asked()).toBe(1));
		refusal = "remote_protocol";
		await b.devices.setHostEnabled(false);
		await until(a, state => state.hosts[0]?.state !== "online");
		await b.devices.setHostEnabled(true);
		await a.devices.connect("nSTUDIO");
		await vi.waitFor(() => expect(lines).toContain("deleted-read-failed"));
		expect(lines.filter(line => line === "deleted-read-failed")).toHaveLength(1);
		expect(heard).toEqual([]);
	});

	it("answers the host's item check with the owner's verdict and passes its bot's room post on, both as the core checked them", async () => {
		const verdict = { allowed: true, mailKey: null };
		const ownerGrantsPeerItem = vi.fn(async () => verdict);
		const roomPost = vi.fn(async () => undefined);
		const bots = () => ({ remote: vi.fn().mockResolvedValue({ applied: true }), roomPost, ownerGrantsPeerItem });
		const { a, b } = await rig.pair({}, { bots });
		b.services.call.mockResolvedValue(null);
		const { deviceId: hostId } = await a.devices.connect("nSTUDIO");
		await vi.waitFor(() => expect(b.services.call.mock.calls.length).toBeGreaterThan(0));
		const conn = b.services.call.mock.calls[0]?.[3] as HostConnection;
		const request = "123e4567-e89b-42d3-a456-426614174000";
		const tab = `item-${"a".repeat(32)}`;
		const check = { item: "i1", generation: 2, session: "/s/w.jsonl" };
		conn.emit("host.item.check", { request: "not-a-uuid", tab, check });
		conn.emit("host.item.check", { request, tab, check: { ...check, extra: 1 } });
		conn.emit("host.bots.roomPost", { room: "r", bot: "b", text: "", id: "p0" });
		conn.emit("host.bots.roomPost", { room: "r", bot: "b", text: "hi", id: "p1", extra: 1 });
		await vi.waitFor(() =>
			expect(b.services.call.mock.calls.some(call => call[1] === "host.item.verdict")).toBe(true),
		);
		expect(ownerGrantsPeerItem.mock.calls).toEqual([[hostId, tab, check]]);
		expect(b.services.call.mock.calls.find(call => call[1] === "host.item.verdict")?.[2]).toEqual({
			request,
			...verdict,
		});
		await vi.waitFor(() =>
			expect(roomPost.mock.calls).toEqual([[{ device: hostId, room: "r", bot: "b", text: "hi", id: "p1" }]]),
		);
	});

	it("reads a working item's live tool and model over the paired host link", async () => {
		const { a, b, hostId } = await rig.connected();
		const query = { protocol: 2, action: "itemsLive", bot: "remote-bot" } as const;
		const line = { item: "working", tool: "Edit", detail: "main.rs", model: "openai/gpt-5.4" };
		b.services.call.mockImplementation(async (_peer, method, params) => {
			if (method !== "host.bots.itemsV2") return null;
			expect(params).toEqual(query);
			return { protocol: 2, live: [line] };
		});
		expect(await a.devices.itemsV2(hostId, query)).toEqual({ protocol: 2, live: [line] });
	});

	it("projects an old host only after its unknown-method response, not a broken v2 read", async () => {
		const { a, b, hostId } = await rig.connected();
		const feed = { protocol: 2, action: "itemsFeed" } as const;
		const method = "host.bots.itemsV2";
		let unavailable = false;
		let lists = 0;
		b.services.call.mockImplementation(async (_peer, name) => {
			if (name === method) throw new Error(unavailable ? `[unsupported] Unknown method ${method}` : "read failed");
			if (name !== "host.bots.list") return null;
			lists++;
			return { version: "epoch.9", state: { items: [], bots: [] } };
		});
		await expect(a.devices.itemsV2(hostId, feed)).rejects.toThrow("read failed");
		const before = lists;
		unavailable = true;
		await expect(a.devices.itemsV2(hostId, feed)).resolves.toMatchObject({ protocol: 2, kind: "seed", legacy: true });
		expect(lists).toBe(before + 1);
	});

	it("reads a shared artifact only when its bytes hash to the SHA-256 the host recorded", async () => {
		const { a, b, hostId } = await rig.connected();
		const bytes = Buffer.from("worker result");
		const id = `art-${"c".repeat(32)}`;
		const sha256 = createHash("sha256").update(bytes).digest("hex");
		const artifact = { id, name: "out/r.md", sha256, size: bytes.length, device: "w", item: "i", generation: 1 };
		let data = bytes.toString("base64");
		b.services.call.mockImplementation(async (_peer, method, params) => {
			if (method !== "host.artifacts.read") return null;
			expect(params).toEqual({ id });
			return { artifact, dataBase64: data };
		});
		const read = await a.devices.readSharedArtifact(hostId, id);
		expect(read.bytes.equals(bytes)).toBe(true);
		expect(read.artifact.sha256).toBe(sha256);
		data = Buffer.from("tampered bits").toString("base64");
		expect(ipcErrorCode(await a.devices.readSharedArtifact(hostId, id).catch(error => error))).toBe(
			"artifact_corrupt",
		);
		b.services.call.mockRejectedValue(codedError("artifact_revoked", "This artifact was revoked."));
		expect(ipcErrorCode(await a.devices.readSharedArtifact(hostId, id).catch(error => error))).toBe(
			"artifact_revoked",
		);
		await expect(a.devices.readSharedArtifact(hostId, "../etc")).rejects.toThrow();
	});

	it("falls back once for a missing write method, never for a lost or malformed write answer", async () => {
		const { a, b, hostId } = await rig.connected();
		const request = { action: "item", id: "i", comment: "one", requestId: "r" } as const;
		const compact = "host.bots.itemsChange";
		let answer = "lost";
		let oldWrites = 0;
		b.services.call.mockImplementation(async (_peer, method, params) => {
			if (method === compact) {
				expect(params).toEqual(request);
				if (answer === "lost") throw new Error("lost the answer after applying");
				if (answer === "broken") return { state: {} };
				throw codedError("unsupported", `Unknown method ${compact}`);
			}
			if (method === "host.bots.command") {
				oldWrites++;
				expect(params).toEqual({ request });
				return { version: "e.2", state: { bots: [], items: [] } };
			}
			return null;
		});
		await expect(a.devices.itemsChange(hostId, request)).rejects.toThrow("lost the answer");
		answer = "broken";
		await expect(a.devices.itemsChange(hostId, request)).rejects.toThrow();
		expect(oldWrites).toBe(0);
		answer = "missing";
		await expect(a.devices.itemsChange(hostId, request)).resolves.toEqual({});
		expect(oldWrites).toBe(1);
	});

	it("keeps a remote bot tab while offline and drops it after its host confirms deletion", async () => {
		const remote = vi.fn().mockResolvedValue({ applied: true });
		const { a, b } = await rig.pair({}, { bots: () => ({ remote, roomPost: vi.fn() }) });
		const seed = { protocol: 2, kind: "seed", version: "v.1", bots: [], open: [], counts: {} };
		b.services.call.mockImplementation(async (_peer, method) => {
			if (method === "host.bots.itemsV2") return seed;
			if (method === "host.projects.command")
				return { projects: [], removed: [], worktrees: {}, botsRoot: "/managed" };
			return null;
		});
		const { deviceId } = await a.devices.connect("nSTUDIO");
		await vi.waitFor(() => expect(remote).toHaveBeenCalledWith(expect.objectContaining({ feed: seed })));
		await b.devices.setHostEnabled(false);
		await until(a, state => state.hosts[0]?.state !== "online");
		const orphan = a.devices.createSidecar(deviceId, "old", "/managed/old", "agent", false);
		orphan.restoredBotId = "gone";
		const closed = vi.fn();
		orphan.on("sessionDeleted", closed);
		const project = a.devices.createSidecar(deviceId, "project", "/projects/one", "agent", false);
		project.restoredBotId = "gone";
		const projectClosed = vi.fn();
		project.on("sessionDeleted", projectClosed);
		try {
			expect(orphan.offline).toBe(true);
			expect(closed).not.toHaveBeenCalled();
			await b.devices.setHostEnabled(true);
			await a.devices.connect("nSTUDIO");
			await vi.waitFor(() => expect(closed).toHaveBeenCalledOnce());
			expect(projectClosed).not.toHaveBeenCalled();
		} finally {
			orphan.dispose();
			project.dispose();
		}
	});

	it("mirrors v2 on link-up and change; only an aggregate reader orders histories", async () => {
		const remote = vi.fn().mockResolvedValue({ applied: true });
		const { a, b } = await rig.pair({}, { bots: () => ({ remote, roomPost: vi.fn() }) });
		const seed = { protocol: 2, kind: "seed", version: "v.1", bots: [], open: [], counts: {} };
		const delta = { protocol: 2, kind: "delta", base: "v.1", version: "v.2", set: [], remove: [], counts: {} };
		const history = { version: "old.1", state: { bots: [], items: [{ id: "i", events: [{ id: 1 }] }] } };
		b.services.call.mockImplementation(async (_peer, method, params) => {
			if (method === "host.bots.itemsV2") return params.since ? delta : seed;
			if (method === "host.bots.list") return history;
			return null;
		});
		const { deviceId } = await a.devices.connect("nSTUDIO");
		const applied = (body: object) => expect.objectContaining({ device: deviceId, online: true, ...body });
		await vi.waitFor(() => expect(remote).toHaveBeenCalledWith(applied({ feed: seed })));
		const conn = b.services.call.mock.calls.find(call => call[1] === "host.bots.itemsV2")?.[3] as HostConnection;
		conn.emit("host.bots.itemsV2Changed", { protocol: 2 });
		await vi.waitFor(() => expect(remote).toHaveBeenCalledWith(applied({ feed: delta })));
		expect(b.services.call.mock.calls.filter(call => call[1] === "host.bots.list")).toHaveLength(0);
		await a.devices.setLegacyBotsDemand(true);
		expect(remote).toHaveBeenCalledWith(applied({ change: history }));
		const comment = {
			base: "old.1",
			version: "old.2",
			set: { bots: [], items: [{ id: "i", events: [{ id: 1 }, { id: 2, text: "next" }] }] },
			remove: { bots: [], items: [] },
		};
		conn.emit("host.bots.changed", comment);
		await vi.waitFor(() => expect(remote).toHaveBeenCalledWith(applied({ change: comment })));
		await a.devices.setLegacyBotsDemand(true);
		expect(b.services.call.mock.calls.filter(call => call[1] === "host.bots.list")).toHaveLength(1);
		await a.devices.setLegacyBotsDemand(false);
		expect(b.services.call.mock.calls.filter(call => call[1] === "host.bots.unlist")).toHaveLength(1);
	});

	it("reads a host's item feed again shortly when a read fails while the link stays up", async () => {
		const remote = vi.fn().mockResolvedValue({ applied: true });
		const { a, b } = await rig.pair({}, { bots: () => ({ remote, roomPost: vi.fn() }) });
		const seed = { protocol: 2, kind: "seed", version: "v.1", bots: [], open: [], counts: {} };
		let fail = 2;
		b.services.call.mockImplementation(async (_peer, method) => {
			if (method !== "host.bots.itemsV2") return null;
			if (fail-- > 0) throw codedError("remote_protocol", "busy");
			return seed;
		});
		const { deviceId } = await a.devices.connect("nSTUDIO");
		const reads = () => b.services.call.mock.calls.filter(call => call[1] === "host.bots.itemsV2").length;
		await vi.waitFor(
			() => expect(remote).toHaveBeenCalledWith(expect.objectContaining({ device: deviceId, feed: seed })),
			{
				timeout: 6_000,
			},
		);
		expect(reads()).toBe(3);
	});

	it("reads a saved feed without a live link and refuses an uncached history or mutation", async () => {
		const seed = { protocol: 2, kind: "seed", version: "v.1", bots: [], open: [], counts: {} };
		const cached = vi.fn(async (_id: string, legacy?: boolean) => (legacy ? null : { feed: seed }));
		const { a } = await rig.pair({}, { bots: () => ({ remote: vi.fn(), roomPost: vi.fn(), cached }) });
		await expect(a.devices.itemsV2("saved", { protocol: 2, action: "itemsFeed" })).resolves.toEqual(seed);
		await expect(
			a.devices.itemsV2("saved", { protocol: 2, action: "itemDetail", bot: "b", id: "i" }),
		).rejects.toThrow();
		await expect(a.devices.itemsChange("saved", { action: "itemsOpened", id: "b" })).rejects.toThrow();
	});

	it("delivers validated v2 invalidations to readers without another bots.list", async () => {
		const { a, b, hostId } = await rig.connected();
		const seed = { protocol: 2, kind: "seed", version: "epoch.1", counts: {}, bots: [], open: [] };
		b.services.call.mockImplementation(async (_peer, method) => (method === "host.bots.itemsV2" ? seed : null));
		expect(await a.devices.itemsV2(hostId, { protocol: 2, action: "itemsFeed" })).toEqual(seed);
		const conn = b.services.call.mock.calls.find(call => call[1] === "host.bots.itemsV2")?.[3] as HostConnection;
		const before = b.services.call.mock.calls.filter(call => call[1] === "host.bots.list").length;
		const heard = vi.fn();
		a.devices.onItemsV2Changed(heard);
		conn.emit("host.bots.itemsV2Changed", { protocol: 2, extra: true });
		conn.emit("host.bots.itemsV2Changed", { protocol: 2 });
		await vi.waitFor(() => expect(heard).toHaveBeenCalledExactlyOnceWith(hostId, false));
		expect(b.services.call.mock.calls.filter(call => call[1] === "host.bots.list")).toHaveLength(before);
		await b.devices.setHostEnabled(false);
		await until(a, state => state.hosts[0]?.state !== "online");
		await b.devices.setHostEnabled(true);
		a.devices.wake("resume");
		await vi.waitFor(() => expect(heard).toHaveBeenLastCalledWith(hostId, true), { timeout: 5_000 });
		expect(b.services.call.mock.calls.filter(call => call[1] === "host.bots.itemsV2")).toHaveLength(1);
	});

	it("holds the host's session summaries: read as the link comes up, a delta on the held version applied, any other version read whole, quiet while offline", async () => {
		const { a, b } = await rig.pair();
		let whole = { version: "e.1", sessions: [summary("/s/a.jsonl")] };
		b.services.call.mockImplementation(async (_peer, method) => (method === "sessions.summaries" ? whole : null));
		const { deviceId } = await a.devices.connect("nSTUDIO");
		await vi.waitFor(() => expect(a.devices.summaries(deviceId)).toEqual(whole));
		expect(summariesPushed(a)).toEqual([{ device: deviceId, change: whole }]);

		// A delta made on the version held applies and goes on to the windows with the device.
		const conn = b.services.call.mock.calls.find(call => call[1] === "sessions.summaries")?.[3] as HostConnection;
		const delta = { base: "e.1", version: "e.2", set: [summary("/s/b.jsonl", "waiting")], remove: ["/s/a.jsonl"] };
		conn.emit(SUMMARIES_EVENT, delta);
		await vi.waitFor(() => expect(summariesPushed(a)).toHaveLength(2));
		expect(summariesPushed(a)[1]).toEqual({ device: deviceId, change: delta });
		expect(a.devices.summaries(deviceId)).toEqual({ version: "e.2", sessions: delta.set });

		// A delta on another version: it missed a change, so it reads the whole set and broadcasts that.
		whole = { version: "e.7", sessions: [summary("/s/c.jsonl")] };
		conn.emit(SUMMARIES_EVENT, { base: "e.5", version: "e.6", set: [], remove: [] });
		await vi.waitFor(() => expect(summariesPushed(a)).toHaveLength(3));
		expect(summariesPushed(a)[2]).toEqual({ device: deviceId, change: whole });
		expect(a.devices.summaries(deviceId)).toEqual(whole);

		// While the link is down nobody knows what the host does: an empty set goes out and none is held.
		await b.devices.setHostEnabled(false);
		await until(a, state => state.hosts[0]?.state !== "online");
		expect(a.devices.summaries(deviceId)).toBeNull();
		expect(summariesPushed(a).at(-1)).toEqual({ device: deviceId, change: { version: "offline", sessions: [] } });
	});

	it("knows the host's own Mobile web address: read as the link comes up, then as the host pushes it", async () => {
		const { a, b } = await rig.pair();
		b.services.call.mockImplementation(async (_peer, method) =>
			method === "host.mobileWeb.link" ? { url: "https://studio.tail1234.ts.net:8443" } : null,
		);
		await a.devices.connect("nSTUDIO");
		const read = await until(a, state => state.hosts[0]?.webUrl !== undefined);
		expect(read.hosts[0]?.webUrl).toBe("https://studio.tail1234.ts.net:8443");

		const conn = b.services.call.mock.calls.find(call => call[1] === "host.mobileWeb.link")?.[3] as HostConnection;
		conn.emit(MOBILE_WEB_LINK_EVENT, { url: null });
		const off = await until(a, state => state.hosts[0]?.webUrl === undefined);
		expect(off.hosts[0]?.webUrl).toBeUndefined();
		// Never an address that is not https.
		conn.emit(MOBILE_WEB_LINK_EVENT, { url: "http://studio:47831" });
		await eventsHandled(a, b, conn);
		const after = a.devices.state();
		expect(after.hosts[0]?.webUrl).toBeUndefined();
	});

	it("tells this computer's windows once when a host's models.yml changed by itself, and sends this computer's own change to its devices", async () => {
		const { a, b } = await rig.connected();
		await vi.waitFor(() =>
			expect(b.services.call.mock.calls.some(call => call[1] === "sessions.summaries")).toBe(true),
		);
		const conn = b.services.call.mock.calls.find(call => call[1] === "sessions.summaries")?.[3] as HostConnection;
		conn.emit(MODELS_CHANGED_EVENT, {});
		await vi.waitFor(() =>
			expect(a.broadcasts.filter(entry => entry.channel === "models-config:changed")).toHaveLength(1),
		);

		b.devices.hostModelsChanged();
		expect(b.services.modelsChanged).toHaveBeenCalledTimes(1);
	});

	it("shows no live state from a host that does not know summaries (an older Momo)", async () => {
		const { a, b } = await rig.pair();
		b.services.call.mockImplementation(async () => {
			throw codedError("unsupported", "Unknown method sessions.summaries");
		});
		const { deviceId } = await a.devices.connect("nSTUDIO");
		await until(a, state => state.hosts[0]?.state === "online");
		await vi.waitFor(() =>
			expect(b.services.call.mock.calls.some(call => call[1] === "sessions.summaries")).toBe(true),
		);
		// A later request on the same link answers after the refused read did: nothing is left in flight.
		expect(await a.devices.keptTabs(deviceId)).toBeNull();
		expect(a.devices.summaries(deviceId)).toBeNull();
		expect(summariesPushed(a)).toEqual([]);
	});

	it("answers null for a host that does not know the method (an older Momo), and rejects for one that is away", async () => {
		const { a, b, hostId } = await rig.connected();
		b.services.call.mockImplementation(async () => {
			throw codedError("unsupported", "Unknown method tabs.kept");
		});
		expect(await a.devices.keptTabs(hostId)).toBeNull();
		expect(await rejectionCode(a.devices.keptTabs("nobody"))).toBe("remote_unknown_device");
	});
});

/** The shell connection to the real core and an owner window with a remote tab on the rig's client. */
async function preview(a: Computer, device: string) {
	const owner = 457;
	const win = Object.assign(new EventEmitter(), {
		webContents: { id: owner, send: () => {} },
		isDestroyed: () => false,
	});
	const pool = new SidecarPool((cwd, kind, fresh, _device, tab) =>
		a.devices.createSidecar(device, tab, cwd, kind, fresh),
	);
	await core().call("ipc.start", { policy: IPC_POLICY, userData: a.userData });
	pool.acquire("/work", win, "t1", undefined, "agent", undefined, false, false, true, undefined, device);
	onTestFinished(() => pool.disposeAll());
	const frames: Array<{ socket: number; kind: string; data?: string; lost?: boolean }> = [];
	const unsubscribe = core().on("remotebytes.relay", event => frames.push(event as (typeof frames)[number]));
	onTestFinished(unsubscribe);
	return {
		open: (socket: number, tabId = "t1") => core().call("preview.pairedRelayOpen", { owner, tabId, socket }),
		send: (socket: number, data: string) => core().push("preview.pairedRelaySend", { socket, data }),
		close: (socket: number) => core().push("preview.pairedRelayClose", { socket }),
		frames,
		port: async (port: number, tab = "t1") =>
			(
				await core().call<{ value: string }>("ipc.call", {
					channel: "preview:host-port",
					dir: "invoke",
					caller: { key: "w457", window: owner },
					args: [tab, port],
				})
			).result.value,
		allowed: async (url: string) => (await core().call<boolean>("preview.tunnelledLoopback", { url })).result,
		release: () => pool.releaseTab("t1"),
	};
}

describe("agent browsing's tunnel to a host tab's relay", () => {
	/** The host's connection to this device, as the host's services see it, and what it was asked, newest last. */
	async function tunnelled() {
		const connected = await rig.connected();
		const { b } = connected;
		await vi.waitFor(() =>
			expect(b.services.call.mock.calls.some(call => call[1] === "sessions.summaries")).toBe(true),
		);
		const conn = b.services.call.mock.calls.find(call => call[1] === "sessions.summaries")?.[3] as HostConnection;
		const asked = () =>
			b.services.call.mock.calls
				.filter(call => String(call[1]).startsWith("host.previewRelay."))
				.map(call => [call[1], call[2]]);
		return { ...connected, conn, asked };
	}

	it("opens on the host, carries frames both ways and tells the host when it closes", async () => {
		const { a, hostId, conn, asked } = await tunnelled();
		const page = await preview(a, hostId);
		await page.open(1);
		expect(asked()).toEqual([["host.previewRelay.open", { rtab: "t1" }]]);

		page.send(1, '{"t":"hello"}');
		page.send(1, '{"t":"cdpEvent"}');
		await vi.waitFor(() => expect(asked()).toHaveLength(3));
		expect(asked().slice(1)).toEqual([
			["host.previewRelay.send", { rtab: "t1", data: '{"t":"hello"}' }],
			["host.previewRelay.send", { rtab: "t1", data: '{"t":"cdpEvent"}' }],
		]);

		conn.emit(PREVIEW_RELAY_EVENT, { kind: "message", rtab: "t1", data: '{"t":"rpc"}' });
		// Another tab's frames, and ones the link cannot read, reach nobody.
		conn.emit(PREVIEW_RELAY_EVENT, { kind: "message", rtab: "t2", data: "other" });
		conn.emit(PREVIEW_RELAY_EVENT, { kind: "message", rtab: "t1" });
		await vi.waitFor(() => expect(page.frames).toEqual([{ socket: 1, kind: "message", data: '{"t":"rpc"}' }]));
		page.close(1);
		page.close(1);
		await vi.waitFor(() => expect(page.frames.slice(1)).toEqual([{ socket: 1, kind: "close", lost: false }]));
		await vi.waitFor(() => expect(asked().at(-1)).toEqual(["host.previewRelay.close", { rtab: "t1" }]));
	});

	it("ends when the host's relay closes, and when the link drops", async () => {
		const { a, b, hostId, conn } = await tunnelled();
		const page = await preview(a, hostId);
		await page.open(2);
		conn.emit(PREVIEW_RELAY_EVENT, { kind: "close", rtab: "t1" });
		await vi.waitFor(() => expect(page.frames).toEqual([{ socket: 2, kind: "close", lost: false }]));
		await page.open(3);
		await b.devices.dispose();
		await vi.waitFor(() => expect(page.frames.slice(1)).toEqual([{ socket: 3, kind: "close", lost: true }]));
		page.send(3, "late");
	});

	it("fails to open when the host has no relay for the tab", async () => {
		const { a, b, hostId } = await tunnelled();
		b.services.call.mockImplementation(async () => {
			throw codedError("relay_unavailable", "This tab has no browser relay running");
		});
		const page = await preview(a, hostId);
		await expect(page.open(4)).rejects.toThrow(/no browser relay running/);
		expect(page.frames).toEqual([{ socket: 4, kind: "close", lost: false }]);
		await expect(page.open(5, "unknown-tab")).rejects.toThrow(/not available for this tab/);
	});
});

describe("a host tab's dev server through this computer's stand-in", () => {
	async function tunnelled() {
		const connected = await rig.connected();
		const { b } = connected;
		await vi.waitFor(() =>
			expect(b.services.call.mock.calls.some(call => call[1] === "sessions.summaries")).toBe(true),
		);
		const conn = b.services.call.mock.calls.find(call => call[1] === "sessions.summaries")?.[3] as HostConnection;
		const asked = () =>
			b.services.call.mock.calls
				.filter(call => String(call[1]).startsWith("host.portTunnel."))
				.map(call => [call[1], call[2]] as [string, Record<string, unknown>]);
		return { ...connected, conn, asked };
	}

	/** The Preview's connection to the stand-in, with what it read so far. */
	async function browse(url: string, host = new URL(url).host) {
		const socket = connect(Number(new URL(url).port), "127.0.0.1");
		const read: Buffer[] = [];
		socket.on("data", data => read.push(data));
		const ended = new Promise<void>(done => socket.on("close", () => done()));
		await new Promise<void>(done => socket.once("connect", () => done()));
		const request = `GET / HTTP/1.1\r\nHost: ${host}\r\n\r\n`;
		socket.write(request);
		return { socket, request, read: () => Buffer.concat(read).toString(), ended };
	}

	it("carries each connection the Preview makes to the host's tab, both ways, and ends it with the host's side", async () => {
		const { a, hostId, conn, asked } = await tunnelled();
		const shell = await preview(a, hostId);
		const url = await shell.port(5173);
		expect(await shell.allowed(url)).toBe(true);
		expect(await shell.allowed(url.replace("http:", "https:"))).toBe(false);
		expect(url).toMatch(/^http:\/\/localhost:\d+\/$/);
		// The same tab and port reuse the stand-in.
		expect(await shell.port(5173)).toBe(url);

		const page = await browse(url);
		await vi.waitFor(() =>
			expect(asked().map(([method]) => method)).toEqual(["host.portTunnel.connect", "host.portTunnel.send"]),
		);
		const [[, connect], [, sent]] = asked();
		expect(connect).toMatchObject({ rtab: "t1", port: 5173 });
		expect(sent).toEqual({ rtab: "t1", conn: connect?.conn, data: Buffer.from(page.request).toString("base64") });

		conn.emit(PORT_TUNNEL_EVENT, {
			kind: "data",
			conn: connect?.conn,
			data: Buffer.from("HTTP/1.1 204 No Content\r\n\r\n").toString("base64"),
		});
		await vi.waitFor(() => expect(page.read()).toBe("HTTP/1.1 204 No Content\r\n\r\n"));
		conn.emit(PORT_TUNNEL_EVENT, { kind: "close", conn: connect?.conn });
		await page.ended;
	});

	it("refuses a request naming another site, and stops standing in when the link drops", async () => {
		const { a, b, hostId, asked } = await tunnelled();
		const shell = await preview(a, hostId);
		const url = await shell.port(5174);
		// DNS rebinding: a page of another site that resolves to this loopback never reaches the host.
		const rebound = await browse(url, `evil.example:${new URL(url).port}`);
		await rebound.ended;
		expect(rebound.read()).toMatch(/^HTTP\/1\.1 421/);
		expect(asked()).toEqual([]);

		await b.devices.dispose();
		await vi.waitFor(async () => {
			const refused = connect(Number(new URL(url).port), "127.0.0.1");
			const failed = await new Promise<boolean>(done => {
				refused.once("error", () => done(true));
				refused.once("connect", () => {
					refused.destroy();
					done(false);
				});
			});
			expect(failed).toBe(true);
		});
		expect(await shell.allowed(url)).toBe(false);
		await expect(shell.port(5174, "unknown-tab")).rejects.toThrow(/Only a tab on a paired computer/);
	});

	it("drops a tab's stand-in and its pending browser connection when that tab closes", async () => {
		const { a, hostId } = await tunnelled();
		const shell = await preview(a, hostId);
		const url = await shell.port(5175);
		const browser = connect(Number(new URL(url).port), "127.0.0.1");
		await new Promise<void>((done, reject) => {
			browser.once("connect", done);
			browser.once("error", reject);
		});
		const ended = new Promise<void>(done => browser.once("close", () => done()));
		shell.release();
		await vi.waitFor(async () => expect(await shell.allowed(url)).toBe(false));
		await ended;
	});

	it("forwards omp update, schedules and session list notices through the core and drops malformed ones", async () => {
		const { a, hostId, conn } = await tunnelled();
		a.broadcasts.length = 0;

		const ompState = {
			enabled: true,
			scheduled: false,
			phase: "idle",
			installed: "19.2.0",
			latest: "19.2.0",
			checkedAt: 1700000000000,
			updatedTo: null,
			failure: null,
		};
		conn.emit(OMP_UPDATE_EVENT, { ...ompState, phase: "invalid" });
		conn.emit(OMP_UPDATE_EVENT, { ...ompState, extra: "dropped" });

		const schedulesState = { paused: false, schedules: [], runs: [], nextRuns: {} };
		conn.emit(SCHEDULES_EVENT, "not-an-object");
		conn.emit(SCHEDULES_EVENT, { paused: "bad" });
		conn.emit(SCHEDULES_EVENT, schedulesState);

		conn.emit(SESSIONS_CHANGED_EVENT, null);

		await vi.waitFor(() => {
			expect(a.broadcasts).toContainEqual({
				channel: IPC_EVENTS.HOST_OMP_UPDATE_STATE,
				data: { device: hostId, state: ompState },
			});
			expect(a.broadcasts).toContainEqual({
				channel: IPC_EVENTS.HOST_SCHEDULES_STATE,
				data: { device: hostId, state: schedulesState },
			});
			expect(a.broadcasts).toContainEqual({
				channel: IPC_EVENTS.SESSIONS_CHANGED,
				data: { device: hostId },
			});
		});
		expect(a.broadcasts.filter(entry => entry.channel === IPC_EVENTS.HOST_OMP_UPDATE_STATE)).toHaveLength(1);
		expect(a.broadcasts.filter(entry => entry.channel === IPC_EVENTS.HOST_SCHEDULES_STATE)).toHaveLength(1);
	});
});
