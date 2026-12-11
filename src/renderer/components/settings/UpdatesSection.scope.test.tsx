/**
 * Settings › Updates keeps each fact on the device it describes (the owner's report on Momo 0.3.0):
 * - This computer: the overview speaks for the app; a tab whose omp is not connected (another runtime, or one still
 *   starting) is never "Updates may be out of date / omp: omp isn't connected". This computer's omp has its own row.
 * - A paired host: its omp is checked through its tab once that tab is ready, a check is never a failure while it
 *   starts, and switching to another device drops the last one's numbers and ignores its late answer.
 */

import { parseHTML } from "linkedom";
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { OmpUpdateState } from "../../../shared/omp-update";
import type { RpcOmpUpdateResult, RpcResponse } from "../../../shared/rpc-types";
import { I18nProvider, translate } from "../../lib/i18n";
import { useModelStore } from "../../stores/model";
import { useUpdaterStore } from "../../stores/updater";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });

interface Shown {
	host: { deviceId: string; name: string; online: boolean } | undefined;
	status: string;
	getOmpUpdate: () => Promise<RpcResponse>;
}

const shown = vi.hoisted(() => ({ value: undefined as unknown as Shown, listeners: new Set<() => void>() }));

function setShown(patch: Partial<Shown>): void {
	shown.value = { ...shown.value, ...patch };
	for (const listener of shown.listeners) listener();
}

vi.mock("../../stores/remote", async () => {
	const { useSyncExternalStore } = await import("react");
	const subscribe = (listener: () => void) => {
		shown.listeners.add(listener);
		return () => shown.listeners.delete(listener);
	};
	const useShown = () => useSyncExternalStore(subscribe, () => shown.value);
	return {
		useFocusedHost: () => useShown().host,
		// The device list holds the computer Settings show, as the remote store's does.
		usePairedHosts: () => {
			const host = useShown().host;
			return host ? [{ deviceId: host.deviceId, name: host.name, state: host.online ? "online" : "offline" }] : [];
		},
		useHostView: (deviceId: string | undefined) => {
			const host = useShown().host;
			return host && host.deviceId === deviceId ? { deviceId, name: host.name, state: "online" } : undefined;
		},
	};
});
vi.mock("../../stores/session", async () => {
	const { useSyncExternalStore } = await import("react");
	const subscribe = (listener: () => void) => {
		shown.listeners.add(listener);
		return () => shown.listeners.delete(listener);
	};
	return {
		useSessionStore: <T,>(select: (state: { status: string }) => T) =>
			select({ status: useSyncExternalStore(subscribe, () => shown.value.status) }),
	};
});
vi.mock("../../lib/tab-rpc", async () => {
	const { useMemo, useSyncExternalStore } = await import("react");
	const subscribe = (listener: () => void) => {
		shown.listeners.add(listener);
		return () => shown.listeners.delete(listener);
	};
	return {
		useTabRpc: () => {
			const getOmpUpdate = useSyncExternalStore(subscribe, () => shown.value.getOmpUpdate);
			return useMemo(() => ({ getOmpUpdate, getPluginDoctor: vi.fn() }), [getOmpUpdate]);
		},
	};
});
vi.mock("../../lib/whats-new", () => ({ useInstalledReleaseSummary: () => "" }));
vi.mock("./AppAutoUpdateRow", () => ({ AppAutoUpdateRow: () => null }));
vi.mock("./DiagnosticsRow", () => ({ DiagnosticsRow: () => null }));
vi.mock("./ProductStar", () => ({ ProductStar: () => null }));
vi.mock("./RemoveFromComputerRow", () => ({ RemoveFromComputerRow: () => null }));
vi.mock("../remote/DeviceChip", () => ({ DeviceChip: ({ deviceId }: { deviceId: string }) => deviceId }));
vi.mock("../remote/HostScope", () => ({ HostScoped: ({ children }: { children: ReactNode }) => children }));

const { UpdatesSection } = await import("./UpdatesSection");

const MINI = { deviceId: "dev-mini", name: "Mac mini", online: true };
const BOOK = { deviceId: "dev-book", name: "MacBook", online: true };

function core(current: string, latest: string): RpcResponse {
	const data: RpcOmpUpdateResult = {
		currentVersion: current,
		latestVersion: latest,
		updateAvailable: current !== latest,
		checkedAt: "2026-12-02T00:00:00.000Z",
		distribution: "system",
		installStrategy: "omp-update",
	};
	return { type: "response", command: "get_omp_update", success: true, data } as RpcResponse;
}

function hostState(patch: Partial<OmpUpdateState> = {}): OmpUpdateState {
	return {
		enabled: true,
		scheduled: true,
		phase: "idle",
		installed: "19.4.1",
		latest: "19.4.1",
		checkedAt: 1,
		updatedTo: null,
		failure: null,
		tested: "19.2.0",
		held: null,
		...patch,
	};
}

let root: Root | null = null;
const hostStates = new Map<string, OmpUpdateState>();

beforeEach(() => {
	useModelStore.setState({ nativeBackend: false });
	useUpdaterStore.getState().setStatus({ state: "not-available", version: "0.3.0" });
	Object.assign(window as unknown as Record<string, unknown>, {
		omp: {
			updater: {
				check: vi.fn(async () => ({ state: "not-available", version: "0.3.0" })),
				version: vi.fn(async () => "0.3.0"),
				authInfo: vi.fn(async () => ({ source: null, hasStoredToken: false, canStore: true })),
				localBuild: vi.fn(async () => ({ state: "none" })),
			},
			ompUpdate: { getState: vi.fn(async () => hostState()), now: vi.fn(), onState: vi.fn(() => () => {}) },
			cliTools: { getState: vi.fn(async () => ({ autoUpdate: true, tools: [] })), onState: vi.fn(() => () => {}) },
			hostOmpUpdate: {
				get: vi.fn(async (device: string) => hostStates.get(device) ?? hostState()),
				now: vi.fn(),
				onState: vi.fn(() => () => {}),
			},
			hostDesktop: {
				get: vi.fn(async () => ({
					version: "0.3.0",
					update: { state: "not-available", version: "0.3.0" },
					appearance: { themeName: null, language: null },
				})),
			},
		},
	});
});

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
	hostStates.clear();
});

async function settle(): Promise<void> {
	for (let i = 0; i < 5; i++) {
		await act(async () => {
			await new Promise(resolve => setTimeout(resolve, 0));
		});
	}
}

async function mount(): Promise<void> {
	root = createRoot(document.body as unknown as globalThis.Element);
	await act(async () => {
		root?.render(
			<I18nProvider>
				<UpdatesSection />
			</I18nProvider>,
		);
	});
	await settle();
}

const banner = () => document.body.textContent?.includes(translate("updates.systemError")) ?? false;
/** The omp line of the paired computer Settings show, in its CLI tools group. */
const hostRow = () =>
	document.body.querySelector(
		"[data-cli-tools-device]:not([data-cli-tools-device='local']) [data-cli-tools-row='omp']",
	);
const versions = () => hostRow()?.querySelector("[data-testid='cli-tools-version-omp']")?.textContent ?? "";

describe("UpdatesSection device scope", () => {
	it("shows no omp failure on this computer whose tab runs no omp, and never asks that tab", async () => {
		const getOmpUpdate = vi.fn(async () => core("19.4.1", "19.4.1"));
		shown.value = { host: undefined, status: "disconnected", getOmpUpdate };
		await mount();
		expect(banner()).toBe(false);
		expect(document.body.textContent).not.toContain(translate("common.notConnected"));
		expect(document.body.textContent).toContain(translate("updates.upToDate"));
		expect(hostRow()).toBeNull();
		// Ready or not, this computer's omp is its updater's (machine setup's row), not a tab's check.
		await act(async () => setShown({ status: "ready" }));
		await settle();
		expect(getOmpUpdate).not.toHaveBeenCalled();
		expect(banner()).toBe(false);
	});

	it("uses the host updater directly when its ready tab runs a provider CLI", async () => {
		useModelStore.setState({ nativeBackend: true });
		const getOmpUpdate = vi.fn(async () => core("1.0.0", "2.0.0"));
		shown.value = { host: MINI, status: "ready", getOmpUpdate };
		await mount();
		expect(getOmpUpdate).not.toHaveBeenCalled();
		expect(versions()).toBe("v19.4.1");
		expect(banner()).toBe(false);
	});

	it("waits for a paired host's tab instead of calling its omp check failed, then checks it", async () => {
		hostStates.set(MINI.deviceId, hostState({ installed: "19.4.1", latest: "19.4.1" }));
		const getOmpUpdate = vi.fn(async () => core("19.4.1", "19.4.1"));
		shown.value = { host: MINI, status: "starting", getOmpUpdate };
		await mount();
		expect(getOmpUpdate).not.toHaveBeenCalled();
		expect(banner()).toBe(false);
		expect(hostRow()?.textContent).not.toContain(translate("updates.checkFailed"));
		expect(versions()).toContain("19.4.1");

		await act(async () => setShown({ status: "ready" }));
		await settle();
		expect(getOmpUpdate).toHaveBeenCalledTimes(1);
		expect(hostRow()?.textContent).toContain(translate("cliTools.phase.up_to_date"));
		expect(document.body.querySelector("[data-testid='omp-update-held']")).toBeNull();
	});

	it("asks nothing of an offline host", async () => {
		const getOmpUpdate = vi.fn(async () => core("19.4.1", "19.4.1"));
		shown.value = { host: { ...MINI, online: false }, status: "ready", getOmpUpdate };
		await mount();
		expect(getOmpUpdate).not.toHaveBeenCalled();
		expect(banner()).toBe(false);
		await act(async () => setShown({ host: MINI }));
		await settle();
		expect(getOmpUpdate).toHaveBeenCalledTimes(1);
	});

	it("names the host in the banner when its omp check really failed", async () => {
		const getOmpUpdate = vi.fn(
			async () =>
				({
					type: "response",
					command: "get_omp_update",
					success: false,
					error: "omp update --check exited 1",
				}) as RpcResponse,
		);
		shown.value = { host: MINI, status: "ready", getOmpUpdate };
		await mount();
		expect(banner()).toBe(true);
		expect(document.body.textContent).toContain("omp (Mac mini):");
		expect(hostRow()?.textContent).toContain(translate("updates.checkFailed"));
	});

	it("drops one host's omp facts when Settings show another device, and ignores the late answer", async () => {
		const miniCheck = Promise.withResolvers<RpcResponse>();
		const miniOmp = vi.fn(() => miniCheck.promise);
		shown.value = { host: MINI, status: "ready", getOmpUpdate: miniOmp };
		hostStates.set(BOOK.deviceId, hostState({ installed: "19.2.0", latest: "19.2.0" }));
		await mount();
		expect(miniOmp).toHaveBeenCalledTimes(1);

		// The person picks the MacBook while the Mac mini's check is still out; the MacBook's tab is still starting.
		const bookOmp = vi.fn(async () => core("19.2.0", "19.2.0"));
		await act(async () => setShown({ host: BOOK, status: "starting", getOmpUpdate: bookOmp }));
		await settle();
		// The Mac mini answers late, with a failure: it never reaches the MacBook's row or the banner.
		await act(async () =>
			miniCheck.resolve({
				type: "response",
				command: "get_omp_update",
				success: false,
				error: "boom",
			} as RpcResponse),
		);
		await settle();
		expect(banner()).toBe(false);
		expect(hostRow()?.textContent).not.toContain(translate("updates.checkFailed"));
		expect(versions()).toContain("19.2.0");
		expect(versions()).not.toContain("19.4.1");

		// And back on This computer nothing of either host stays.
		await act(async () => setShown({ host: undefined, status: "ready" }));
		await settle();
		expect(hostRow()).toBeNull();
		expect(banner()).toBe(false);
	});
});
