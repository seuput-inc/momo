/**
 * Devices & connections reads the computer's device and block lists only where this page may (`pairing-admin`,
 * ipc-policy.ts): a paired web page reads its state alone and never sends what the host refuses with `web_forbidden`.
 */
import { afterEach, describe, expect, it } from "vitest";
import { DEFAULT_WEB_GRANTS } from "../../shared/web-protocol";
import { fakeMobileWeb, mobileWebState } from "../test-support/mobile-web";
import { setWebRuntime, type WebRuntime } from "../web/runtime";
import { loadMobileWeb, useMobileWebStore } from "./mobile-web";

function install() {
	const fake = fakeMobileWeb(mobileWebState({ enabled: true }), [], []);
	(globalThis as { window?: unknown }).window = { omp: { mobileWeb: fake.api } };
	return fake.api;
}

afterEach(() => {
	setWebRuntime(null as unknown as WebRuntime);
	useMobileWebStore.getState().reset();
});

describe("loadMobileWeb", () => {
	it("reads the state, the devices and the blocks on the computer itself", async () => {
		const api = install();
		await loadMobileWeb();
		expect(api.getState).toHaveBeenCalledTimes(1);
		expect(api.devices.list).toHaveBeenCalledTimes(1);
		expect(api.devices.blocked).toHaveBeenCalledTimes(1);
		expect(useMobileWebStore.getState()).toMatchObject({ devices: [], blocked: [] });
	});

	it("reads only the state on a paired web page that holds no pairing-admin grant", async () => {
		const api = install();
		expect(DEFAULT_WEB_GRANTS).not.toContain("pairing-admin");
		setWebRuntime({ grants: () => DEFAULT_WEB_GRANTS } as unknown as WebRuntime);
		await loadMobileWeb();
		expect(api.getState).toHaveBeenCalledTimes(1);
		expect(api.devices.list).not.toHaveBeenCalled();
		expect(api.devices.blocked).not.toHaveBeenCalled();
		const store = useMobileWebStore.getState();
		expect(store.state?.enabled).toBe(true);
		expect(store.loadError).toBeNull();
		expect(store.devices).toBeNull();
	});
});
