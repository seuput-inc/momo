import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
	MOBILE_WEB_COMMAND,
	MOBILE_WEB_GET_STATE,
	MOBILE_WEB_STATE,
	type MobileWebState,
} from "../../shared/mobile-web";
import { core, stopCore } from "../core/process";
import { PrefsStore } from "../prefs-store";
import { IPC_POLICY } from "../web/ipc-policy";
import { MOBILE_WEB_PREFS, MobileWebService } from "./service";
import { defaultTailscaleScenario, fakeTailscaleCli, USER_SERVE, USER_SERVE_HOST } from "./test-fake-tailscale";

vi.setConfig({ testTimeout: 60_000 });

const services: MobileWebService[] = [];
afterEach(() => {
	for (const service of services.splice(0)) service.dispose();
});

/** The state machine lives in the core process: one that ends takes it along, and main must put it back. */
describe("MobileWebService after the core process ended", () => {
	it("reads the switch from the prefs again, keeps polling, and still turns off cleanly", async () => {
		const scenario = defaultTailscaleScenario();
		const calls: string[][] = [];
		const located = fakeTailscaleCli(scenario, calls);
		const store = new Map<string, unknown>();
		const states: string[] = [];
		const service = new MobileWebService({
			platform: "darwin",
			prefs: {
				get: key => store.get(key),
				set: (key, value) => void store.set(key, value),
				delete: key => void store.delete(key),
			},
			server: { start: async () => ({ port: 51000 }), stop: async () => {}, configure: () => {} },
			serveSecret: () => "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQ",
			setup: { installForConnection: async () => Promise.reject(new Error("unused")), cancel: () => true },
			locate: async () => located(),
			startApp: async () => ({ code: 0, line: null }),
			openExternal: async () => {},
			openSystemSettings: async () => {},
			onState: state => states.push(state.phase),
		});
		services.push(service);
		await service.request({ action: "enable" });
		expect(service.state()).toMatchObject({ phase: "ready", published: true });
		const statuses = () => calls.filter(args => args[0] === "status").length;
		const before = statuses();

		// The core ends (a crash, or a stop): the next request starts a new one with no memory of this service.
		await stopCore();
		await vi.waitFor(() => expect(statuses()).toBeGreaterThan(before), { timeout: 30_000 });
		await vi.waitFor(() => expect(service.state()).toMatchObject({ phase: "ready", published: true }), {
			timeout: 30_000,
		});
		// The poll goes on in the new core, and its record of what it published is the prefs' (still there).
		const polled = statuses();
		await service.refresh();
		expect(statuses()).toBeGreaterThan(polled);

		const off = await service.request({ action: "disable" });
		expect(off).toMatchObject({ enabled: false, phase: "off", published: false });
		expect(scenario.serve.Web).toEqual(USER_SERVE.Web);
		expect(JSON.stringify(scenario.serve.Web?.[`${USER_SERVE_HOST}:443`])).toBe(
			JSON.stringify(USER_SERVE.Web?.[`${USER_SERVE_HOST}:443`]),
		);
		expect(store.has(MOBILE_WEB_PREFS.serve)).toBe(false);
		expect(store.get(MOBILE_WEB_PREFS.enabled)).toBe(false);
	});
});

it("runs page commands, policy writes and the restart poll without main's CLI, timer or preference ports", async () => {
	const dir = mkdtempSync(join(tmpdir(), "momo-mobile-desktop-"));
	const prefs = new PrefsStore(join(dir, "prefs.json"));
	const scenario = defaultTailscaleScenario();
	const cli = await fakeTailscaleCli(scenario)();
	vi.stubEnv("MOMO_TAILSCALE", cli.path);
	const asks: string[] = [];
	const pages: MobileWebState[] = [];
	const detach = core().on("pages.broadcast", event => {
		const { channel, data } = event as { channel: string; data: MobileWebState };
		if (channel === MOBILE_WEB_STATE) pages.push(data);
	});
	const unwatch = core().on("mobileWeb.ask", data => asks.push((data as { op: string }).op));
	const service = new MobileWebService({
		desktopPrefs: prefs.path,
		platform: process.platform === "win32" ? "win32" : "darwin",
		prefs,
		server: { start: async () => ({ port: 51000 }), stop: async () => {}, configure: () => {} },
		serveSecret: () => "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQ",
		setup: { installForConnection: async () => Promise.reject(new Error("unused")), cancel: () => true },
		openExternal: async () => {},
		openSystemSettings: async () => {},
		onState: () => {},
	});
	const invoke = async (...args: unknown[]) => {
		await core().call("ipc.start", { policy: IPC_POLICY, userData: dir, client: "shell" });
		const { result } = await core().call<{ value: MobileWebState }>("ipc.call", {
			caller: { key: "w1", window: 1 },
			channel: args.length ? MOBILE_WEB_COMMAND : MOBILE_WEB_GET_STATE,
			dir: "invoke",
			args,
		});
		return result.value;
	};
	try {
		await service.start();
		expect(await invoke()).toMatchObject({ enabled: false, phase: "off", install: null });
		for (const invalid of [
			{ action: "tick" },
			{ action: "watch", on: 1 },
			{ action: "set-allowed-users", users: Array(101).fill("user") },
			{ action: "set-allowed-users", users: [`${"😀".repeat(160)}x`] },
		])
			await expect(invoke(invalid)).rejects.toThrow("Invalid Mobile web request");
		expect(await invoke({ action: "set-allowed-users", users: [" Alice ", "alice", ""] })).toMatchObject({
			allowedUsers: ["Alice"],
		});
		expect(await invoke({ action: "set-confirm-new-devices", on: true })).toMatchObject({ confirmNewDevices: true });
		expect(pages.at(-1)).toMatchObject({ allowedUsers: ["Alice"], confirmNewDevices: true });
		expect(prefs.get(MOBILE_WEB_PREFS.confirmNewDevices)).toBe(true);
		expect(await invoke({ action: "enable" })).toMatchObject({ phase: "ready", published: true });
		await invoke({ action: "watch", on: true });
		await stopCore();
		await vi.waitFor(
			async () => {
				expect(await invoke()).toMatchObject({
					phase: "ready",
					published: true,
					allowedUsers: ["Alice"],
					confirmNewDevices: true,
				});
			},
			{ timeout: 30_000 },
		);
		expect(await invoke({ action: "disable" })).toMatchObject({ phase: "off", published: false });
		expect(scenario.serve.Web).toEqual(USER_SERVE.Web);
		expect(asks).toContain("serverStart");
		expect(asks.filter(op => !["serverStart", "serverStop", "serverConfigure", "serveSecret"].includes(op))).toEqual(
			[],
		);
	} finally {
		unwatch();
		detach();
		service.dispose();
		vi.unstubAllEnvs();
		rmSync(dir, { recursive: true, force: true });
	}
});
