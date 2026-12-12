/**
 * Settings › Updates & about density & card layout invariants (Item 149):
 * - Release summary renders at most once (on the unified Momo hero, with More/Less when long) and is NEVER repeated
 *   on the paired host's Current/Latest comparison line.
 * - Local Momo identity, version pill, status badge, and primary action are unified in one hero (no redundant
 *   second "Momo · This device" status row).
 * - All four primary cards (App Updates, Runtime & Tools, Storage & Auto-Cleanup, Diagnostics & About) render and
 *   wire every control cleanly.
 */

import { parseHTML } from "linkedom";
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DiskCareState } from "../../../shared/disk-care";
import type { UpdateStatus } from "../../../shared/ipc-types";
import type { OmpUpdateState } from "../../../shared/omp-update";
import type { RpcOmpUpdateResult, RpcResponse } from "../../../shared/rpc-types";
import { autoCleanupFixture } from "../../dev-harness/fixture-resources";
import { I18nProvider, loadLocale, setLanguageOverride, translate } from "../../lib/i18n";
import { resetLastReadForTest } from "../../lib/last-read";
import { useOmpUpdateStore } from "../../stores/omp-update";
import { useUpdaterStore } from "../../stores/updater";

const FIXTURE_CHANGELOG = `# Changelog

## [0.7.0] - 2026-12-03

연결한 컴퓨터의 AI 계정을 설정에서 관리하고, 사용 한도에 도달하면 잔여 한도가 있는 계정으로 전환할 수 있습니다.

<!-- en -->
Manage paired computer AI accounts in Settings and switch to an account with remaining quota when you hit a usage limit.
`;

vi.mock("../../../../CHANGELOG.md?raw", () => ({ default: FIXTURE_CHANGELOG }));

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });

const MINI = { deviceId: "dev-mini", name: "맥미니", online: true };
let activeHost: typeof MINI | undefined = MINI;

vi.mock("../../stores/remote", () => ({
	useFocusedHost: () => activeHost,
	usePairedHosts: () =>
		activeHost ? [{ deviceId: activeHost.deviceId, name: activeHost.name, state: "online" }] : [],
	useHostView: (deviceId: string | undefined) =>
		activeHost && activeHost.deviceId === deviceId ? { deviceId, name: activeHost.name, state: "online" } : undefined,
}));
vi.mock("../../stores/session", () => ({
	useSessionStore: <T,>(select: (state: { status: string }) => T) => select({ status: "ready" }),
}));
const tabRpcMock = vi.hoisted(() => ({
	getOmpUpdate: vi.fn(
		async () =>
			({
				type: "response",
				command: "get_omp_update",
				success: true,
				data: {
					currentVersion: "19.4.1",
					latestVersion: "19.4.1",
					updateAvailable: false,
					checkedAt: "2026-12-03T00:00:00.000Z",
					distribution: "system",
					installStrategy: "omp-update",
				} satisfies RpcOmpUpdateResult,
			}) as RpcResponse,
	),
	getPluginDoctor: vi.fn(async () => ({
		type: "response",
		command: "get_plugin_doctor",
		success: true,
		data: { checks: [{ name: "core", status: "ok", message: "ok" }] },
	})),
}));

vi.mock("../../lib/tab-rpc", () => ({
	useTabRpc: () => tabRpcMock,
}));
vi.mock("../remote/DeviceChip", () => ({
	DeviceChip: ({ deviceId }: { deviceId: string }) => <span data-device-chip={deviceId}>{deviceId}</span>,
}));
vi.mock("../remote/HostScope", () => ({ HostScoped: ({ children }: { children: ReactNode }) => children }));

const { loadChangelog } = await import("../../lib/whats-new");
const { UpdatesSection } = await import("./UpdatesSection");

const GB = 1_073_741_824;
const updaterCheck = vi.fn<() => Promise<UpdateStatus>>(async () => ({ state: "not-available", version: "0.7.0" }));
const hostDesktopUpdate = vi.fn(async () => ({
	version: "0.7.0",
	update: { state: "not-available" as const, version: "0.7.0" },
	appearance: { themeName: null, language: null },
}));
const diskCareRun = vi.fn(
	async (): Promise<DiskCareState> => ({
		running: false,
		automatic: true,
		usage: { measuredAt: 1, total: 5 * GB, parts: [] },
		lastRun: {
			trigger: "daily",
			startedAt: 1,
			endedAt: Date.now(),
			freedBytes: 2 * GB,
			actions: [],
			kept: 0,
			failed: 0,
		},
	}),
);
const sessionsAct = vi.fn(async () => ({ kind: "autoCleanup" as const, report: autoCleanupFixture(true) }));
const prefsSet = vi.fn(async () => {});

let root: Root | null = null;

async function settle(): Promise<void> {
	for (let i = 0; i < 6; i++) {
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

beforeEach(() => {
	activeHost = MINI;
	useUpdaterStore.getState().setStatus({ state: "not-available", version: "0.7.0" });
	useOmpUpdateStore.getState().reset();
	resetLastReadForTest();
	Object.assign(window as unknown as Record<string, unknown>, {
		omp: {
			updater: {
				check: updaterCheck,
				version: vi.fn(async () => "0.7.0"),
				installMode: vi.fn(async () => "relaunch"),
				authInfo: vi.fn(async () => ({ source: null, hasStoredToken: false, canStore: true })),
			},
			prefs: { get: vi.fn(async () => true), set: prefsSet },
			hostDesktop: {
				get: vi.fn(async () => ({
					version: "0.7.0",
					update: { state: "not-available", version: "0.7.0" },
					appearance: { themeName: null, language: null },
				})),
				update: hostDesktopUpdate,
			},
			hostOmpUpdate: {
				get: vi.fn(
					async (): Promise<OmpUpdateState> => ({
						enabled: true,
						scheduled: true,
						phase: "idle",
						installed: "19.4.1",
						latest: "19.4.1",
						tested: "19.2.0",
						checkedAt: 1,
						updatedTo: null,
						failure: null,
						held: null,
					}),
				),
				now: vi.fn(),
				onState: vi.fn(() => () => {}),
			},
			cliTools: { getState: vi.fn(async () => ({ autoUpdate: true, tools: [] })), onState: vi.fn(() => () => {}) },
			ompUpdate: {
				getState: vi.fn(
					async (): Promise<OmpUpdateState> => ({
						enabled: true,
						scheduled: true,
						phase: "idle",
						installed: "19.4.1",
						latest: "19.4.1",
						tested: "19.2.0",
						checkedAt: 1,
						updatedTo: null,
						failure: null,
						held: null,
					}),
				),
				now: vi.fn(),
				onState: vi.fn(() => () => {}),
			},
			diskCare: {
				getState: vi.fn(
					async (): Promise<DiskCareState> => ({
						running: false,
						automatic: true,
						usage: { measuredAt: 1, total: 5 * GB, parts: [] },
						lastRun: {
							trigger: "daily",
							startedAt: 1,
							endedAt: Date.now() - 120_000,
							freedBytes: 25 * GB,
							actions: [],
							kept: 0,
							failed: 0,
						},
					}),
				),
				run: diskCareRun,
				onState: vi.fn(() => () => {}),
			},
			sessions: {
				use: vi.fn(async () => ({ ...autoCleanupFixture(true), previewPending: null })),
				act: sessionsAct,
			},
			runtime: { diagnostics: vi.fn(async () => "Momo diagnostics") },
			githubAuth: { productStar: vi.fn(async () => ({ starred: false })) },
		},
	});
});

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	setLanguageOverride(null);
	while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
	updaterCheck.mockReset();
	updaterCheck.mockImplementation(async () => ({ state: "not-available", version: "0.7.0" }));
	tabRpcMock.getOmpUpdate.mockClear();
	tabRpcMock.getPluginDoctor.mockClear();
	hostDesktopUpdate.mockClear();
	diskCareRun.mockClear();
	sessionsAct.mockClear();
	prefsSet.mockClear();
});

describe("UpdatesSection redesigned card layout", () => {
	it.each(["ko", "en"] as const)(
		"shows the release summary at most once in %s and never repeats it on host Current/Latest lines",
		async lang => {
			await Promise.all([loadLocale(lang), loadChangelog()]);
			setLanguageOverride(lang);
			await mount();

			const expectedSentence =
				lang === "ko"
					? "연결한 컴퓨터의 AI 계정을 설정에서 관리하고, 사용 한도에 도달하면 잔여 한도가 있는 계정으로 전환할 수 있습니다."
					: "Manage paired computer AI accounts in Settings and switch to an account with remaining quota when you hit a usage limit.";

			const fullText = document.body.textContent ?? "";
			const occurrences = fullText.split(expectedSentence).length - 1;
			expect(occurrences).toBe(1);

			// Hero summary is clamped by default with an expand toggle for long sentences.
			const summary = document.body.querySelector("[data-about-brand] [data-version-summary='installed']");
			expect(summary?.textContent).toBe(expectedSentence);
			expect(summary?.className).toContain("line-clamp-1");
			const toggle = document.body.querySelector("[data-version-summary-toggle]") as HTMLButtonElement | null;
			expect(toggle).not.toBeNull();
			expect(toggle?.getAttribute("aria-expanded")).toBe("false");
			await act(async () => toggle?.click());
			expect(toggle?.getAttribute("aria-expanded")).toBe("true");
			expect(summary?.className).not.toContain("line-clamp-1");

			// Host row shows only the compact single-line version delta with zero release blurb.
			const hostVersion = document.body.querySelector("[data-host-desktop-version]");
			expect(hostVersion?.textContent).toContain("v0.7.0");
			expect(hostVersion?.textContent).not.toContain(expectedSentence);
			expect(document.body.querySelectorAll("[data-version-summary='host-installed']")).toHaveLength(0);
			expect(document.body.querySelectorAll("[data-version-summary='host-latest']")).toHaveLength(0);
		},
	);

	it("unifies Momo identity, version pill, status badge, and check action in one hero with no redundant local row", async () => {
		await loadLocale("ko");
		setLanguageOverride("ko");
		await mount();

		const appCard = document.body.querySelector("[data-settings-group='app']");
		expect(appCard).not.toBeNull();
		const hero = appCard?.querySelector("[data-about-brand]");
		expect(hero?.textContent).toContain("Momo");
		expect(hero?.textContent).toContain("v0.7.0");
		expect(hero?.textContent).toContain(translate("updates.upToDate"));
		expect(hero?.textContent).toContain(translate("updates.checkAll"));

		// Only two SettingsRow items in Card 1 beside the hero: auto-update toggle + remote host row (no redundant local Momo row).
		const rowIds = Array.from(appCard?.querySelectorAll("[data-setting-row]") ?? []).map(el => el.id);
		expect(rowIds).toEqual(["setting-gui-appAutoUpdate", "setting-updates-host"]);
	});

	it("renders all four cohesive cards and wires every interactive control", async () => {
		await loadLocale("ko");
		setLanguageOverride("ko");
		await mount();

		expect(document.body.querySelector("[data-settings-group='app']")).not.toBeNull();
		expect(document.body.querySelector("[data-settings-group='runtime']")).toBeNull();
		expect(document.body.querySelector("[data-settings-group='cli-tools']")).not.toBeNull();
		expect(document.body.querySelector("[data-settings-group='storage']")).not.toBeNull();
		expect(document.body.querySelector("[data-settings-group='diagnostics']")).not.toBeNull();

		// CLI tools follow the selected host, including its update preference.
		const toolsCard = document.body.querySelector(`[data-cli-tools-device='${MINI.deviceId}']`);
		expect(document.body.querySelectorAll("[data-cli-tools-device]")).toHaveLength(1);
		const ompRow = toolsCard?.querySelector("[data-cli-tools-row='omp']");
		expect(ompRow?.querySelector("[data-testid='cli-tools-version-omp']")?.textContent).toBe("v19.4.1");
		expect(ompRow?.querySelector("[data-testid='omp-tested']")?.textContent).toContain("19.2.0");
		const toolsToggle = toolsCard?.querySelector("#setting-gui-toolsAutoUpdate [role='switch']") as HTMLElement;
		expect(toolsToggle).not.toBeNull();
		await act(async () => toolsToggle.click());
		expect(prefsSet).toHaveBeenCalledWith("toolsAutoUpdate", false, MINI.deviceId);

		// Storage card: disk usage + clean button + auto-cleanup run now + rule switches.
		const storageCard = document.body.querySelector("[data-settings-group='storage']");
		expect(storageCard?.querySelector("[data-testid='disk-care-status']")?.textContent).toContain("5.0 GB");
		await act(async () => (storageCard?.querySelector("[data-testid='disk-care-clean']") as HTMLElement)?.click());
		expect(diskCareRun).toHaveBeenCalledTimes(1);
		await act(async () => (storageCard?.querySelector("[data-auto-cleanup-run-now]") as HTMLElement)?.click());
		expect(sessionsAct).toHaveBeenCalledWith({ kind: "cleanupRunNow" });
		expect(storageCard?.querySelector("#auto-cleanup-merged")).not.toBeNull();
		expect(storageCard?.querySelector("#auto-cleanup-unchanged")).not.toBeNull();

		// Diagnostics & About card: plugin doctor, diagnostics preview/download/live log, GitHub star.
		const diagCard = document.body.querySelector("[data-settings-group='diagnostics']");
		expect(diagCard?.querySelector("#setting-diagnostics")).not.toBeNull();
		expect(diagCard?.querySelector("[data-diagnostics-toggle]")).not.toBeNull();
		expect(diagCard?.querySelector("[data-diagnostics-live-log]")).not.toBeNull();
		expect(diagCard?.querySelector("#setting-about-star")).not.toBeNull();
	});

	it("offers only Now and Later while a downloaded update counts down", async () => {
		const downloaded: UpdateStatus = {
			state: "downloaded",
			version: "0.8.0",
			mode: "relaunch",
			restartAt: Date.now() + 60000,
		};
		updaterCheck.mockResolvedValue(downloaded);
		useUpdaterStore.getState().setStatus(downloaded);
		await loadLocale("ko");
		setLanguageOverride("ko");
		await mount();
		const hero = document.body.querySelector("[data-about-brand]")!;
		expect(
			[...hero.querySelectorAll("button:not([data-version-summary-toggle])")].map(button => button.textContent),
		).toEqual([translate("updater.card.restartNow"), translate("updater.card.later")]);
	});

	it("keeps a manual re-check control for host omp when local Momo update is downloaded and ready", async () => {
		const downloaded: UpdateStatus = { state: "downloaded", version: "0.8.0", mode: "relaunch" };
		updaterCheck.mockResolvedValue(downloaded);
		useUpdaterStore.getState().setStatus(downloaded);
		await loadLocale("ko");
		setLanguageOverride("ko");
		await mount();

		const hero = document.body.querySelector("[data-about-brand]");
		expect(hero?.textContent).toContain(translate("updater.restart"));
		expect(tabRpcMock.getOmpUpdate).toHaveBeenCalledTimes(1);

		const recheck = hero?.querySelector("[data-updates-recheck]") as HTMLButtonElement | null;
		expect(recheck).not.toBeNull();
		expect(recheck?.getAttribute("aria-label")).toBe(translate("updates.checkAll"));

		await act(async () => recheck?.click());
		await settle();
		expect(tabRpcMock.getOmpUpdate).toHaveBeenCalledTimes(2);
	});

	it("shows the target version once in the hero when an update is available before download", async () => {
		const available: UpdateStatus = { state: "available", version: "0.8.0", mode: "relaunch" };
		updaterCheck.mockResolvedValue(available);
		useUpdaterStore.getState().setStatus(available);
		await loadLocale("ko");
		setLanguageOverride("ko");
		await mount();

		const heroText = document.body.querySelector("[data-about-brand]")?.textContent ?? "";
		expect(heroText).toContain("v0.7.0");
		expect(heroText).toContain(translate("updates.availableShort"));
		expect(heroText.split("v0.8.0").length - 1).toBe(1);
	});
});
