/**
 * Settings while the focused tab runs on a paired host: a banner names the
 * host, app-scoped sections carry "This device" in the nav and inside mixed
 * sections, and an unreachable host's sections show its offline notice
 * instead of stale or local data. A local tab shows none of it.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { pairedAccountRequest, REMOTE_ACCOUNTS } from "../../../shared/account-channels";
import type { HostView, RemoteLinkState, RemoteState } from "../../../shared/ipc-types";
import { createOmpApi } from "../../../shared/omp-api";
import { emptyOrchestrationConfig } from "../../../shared/orchestration";
import { resetShellModeForTests } from "../../hooks/use-shell-mode";
import { I18nProvider } from "../../lib/i18n";
import { useAccountsStore } from "../../stores/accounts";
import { useRemoteStore } from "../../stores/remote";
import { useSessionStore } from "../../stores/session";
import { setFocusedSessionRuntime } from "../../stores/session-runtime-context";
import { useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";
import { fakeMobileWeb, readyMobileWebState } from "../../test-support/mobile-web";
import { setWebRuntime, type WebRuntime } from "../../web/runtime";
import ComposerOrchestrationSection from "../layout/composer/ComposerOrchestrationSection";
import { SettingsPage } from "./SettingsPage";

const { document, window, Event, CustomEvent, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, {
	document,
	window,
	Event,
	CustomEvent,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
	requestAnimationFrame: (callback: () => void) => setTimeout(callback, 0),
	cancelAnimationFrame: (id: number) => clearTimeout(id),
});

let localPlatform = "darwin";
const notConnected = { type: "response", command: "test", success: false, error: "not connected" };
Object.assign(window as unknown as Record<string, unknown>, {
	history: { pushState: vi.fn(), back: () => window.dispatchEvent(new Event("popstate")) },
	omp: {
		controlSocket: { failure: async () => null },
		mobileWeb: fakeMobileWeb().api,
		remote: {
			getState: vi.fn(async () => {
				throw new Error("the test applies the state itself");
			}),
			watchTailnet: vi.fn(async () => []),
			onTailnet: vi.fn(() => () => {}),
		},
		prefs: {
			defaultBrowserStatus: async () => ({ browsers: [] }),
			macPermissionsStatus: vi.fn(async () => ({ accessibility: true, screen: true })),
			get: vi.fn(async () => undefined),
			set: vi.fn(async () => {}),
		},
		system: { info: vi.fn(async () => ({ deviceLanguage: "en-US", platform: localPlatform })) },
		sidecar: { restart: vi.fn(async () => {}) },
		events: { onConfigUpdate: vi.fn(() => () => {}) },
		rpc: {
			getSettingsSchema: vi.fn(async () => notConnected),
			getSettings: vi.fn(async () => notConnected),
		},
		schedules: {
			command: vi.fn(async () => ({ paused: false, schedules: [], runs: [], nextRuns: {} })),
			readLog: vi.fn(async () => ""),
			onState: vi.fn(() => () => {}),
			onHostState: vi.fn(() => () => {}),
		},
	},
});

const HOST_ID = "host-studio";

function remoteState(state: RemoteLinkState, platform?: string): RemoteState {
	const hosts: HostView[] = [{ deviceId: HOST_ID, name: "Studio", state, platform }];
	return {
		tailnet: "ready",
		host: {
			enabled: false,
			name: "laptop",
			port: null,
			addresses: [],
			listenError: null,
			peers: [],
			keepAwake: true,
			keepingAwake: false,
			usedBy: [],
		},
		hosts,
		forgotten: [],
	};
}

/** One focused tab, on the paired host or on this device. */
function focusTab(device: string | undefined, link: RemoteLinkState = "online", platform?: string): void {
	useRemoteStore.getState().apply(remoteState(link, platform));
	useTabsStore.setState({
		tabs: [{ id: "t1", cwd: "/Users/kim/app", status: "starting", kind: "agent", unreadDone: false, device }],
		activeTabId: "t1",
	});
	setFocusedSessionRuntime("t1");
	// Not ready: the schema loader stays idle, so only the scope decides what renders.
	useSessionStore.setState({ status: link === "online" ? "starting" : "error" });
}

let root: Root | null = null;

async function openSettings(section: string): Promise<void> {
	useUiStore.setState({ settingsTab: section });
	root = createRoot(document.body as unknown as globalThis.Element);
	await act(async () => {
		root?.render(
			<I18nProvider>
				<SettingsPage />
			</I18nProvider>,
		);
	});
}

function query(selector: string) {
	return document.querySelector(selector);
}

async function submitModelSearch(value: string) {
	const search = query('[role="listbox"]')?.parentElement?.querySelector("input") as unknown as Record<
		string,
		unknown
	>;
	const key = Object.keys(search).find(key => key.startsWith("__reactProps$"))!;
	const props = () => search[key] as { onChange(event: object): void; onKeyDown(event: object): void };
	await act(async () => props().onChange({ target: { value } }));
	await act(async () => props().onKeyDown({ key: "Enter", preventDefault() {} }));
}

function navTag(section: string): boolean {
	return query(`[data-settings-nav="${section}"] [data-this-device-tag]`) !== null;
}

afterEach(async () => {
	await act(async () => {
		root?.unmount();
	});
	root = null;
	localPlatform = "darwin";
	delete document.documentElement.dataset.platform;
	while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
	useTabsStore.getState().reset();
	useRemoteStore.getState().reset();
	useSessionStore.getState().reset();
	setFocusedSessionRuntime(null);
});

describe("Settings without an omp bridge", () => {
	it("keeps malformed custom summary models editable and preserves the saved selector until a valid choice", async () => {
		focusTab(undefined);
		const get = vi.mocked(window.omp.prefs.get);
		const set = vi.mocked(window.omp.prefs.set);
		get.mockImplementation(async key => (key === "directSummaryModel" ? "OpenAI:small" : undefined));
		set.mockClear();
		try {
			await openSettings("agent");
			const trigger = query('#setting-gui-directSummaryModel [aria-haspopup="listbox"]') as HTMLButtonElement;
			expect(trigger.textContent).toContain("openai/small");
			await act(async () => trigger.click());
			for (const invalid of ["unknown/model", "openai/", "openai/@default", "google//name", "openrouter:a b"]) {
				await submitModelSearch(invalid);
				expect(query('[role="alert"]')?.textContent).toContain("provider/model");
				expect(trigger.getAttribute("aria-expanded")).toBe("true");
				expect(set).not.toHaveBeenCalled();
			}
			await submitModelSearch(" OpenRouter:vendor/model:free ");
			expect(set).toHaveBeenCalledExactlyOnceWith("directSummaryModel", "openrouter/vendor/model:free");
			expect(trigger.textContent).toContain("openrouter/vendor/model:free");
		} finally {
			get.mockImplementation(async () => undefined);
		}
	});

	it("saves and clears a registered Direct API summary model without loading a stock catalog", async () => {
		focusTab(undefined);
		const account = {
			enabled: true,
			backend: { kind: "direct_api", provider: "open_router" },
			cachedModels: [{ id: "vendor/summary:free", name: "Summary", provider: "vendor" }],
		};
		const list = vi.fn(async () => ({
			revision: 1,
			accounts: [
				account,
				{ ...account, enabled: false, backend: { kind: "direct_api", provider: "google" } },
				{ ...account, backend: { kind: "provider_cli", provider: "codex" } },
			],
		}));
		Reflect.set(window.omp, "accounts", { list });
		try {
			await openSettings("agent");
			const trigger = query('#setting-gui-directSummaryModel [aria-haspopup="listbox"]') as HTMLButtonElement;
			expect(trigger?.textContent).toContain("Current chat model");
			expect(window.omp.prefs.get).toHaveBeenCalledWith("directSummaryModel");
			await act(async () => trigger.click());
			const selector = "openrouter/vendor/summary:free";
			const options = document.querySelectorAll('[role="option"]');
			expect(options).toHaveLength(1);
			expect(options[0].getAttribute("title")).toContain(selector);
			await act(async () => (options[0] as HTMLButtonElement).click());
			expect(window.omp.prefs.set).toHaveBeenLastCalledWith("directSummaryModel", selector);
			await act(async () => trigger.click());
			const clear = [...document.querySelectorAll('[role="option"]')].find(row =>
				row.textContent?.includes("Current chat model"),
			);
			await act(async () => (clear as HTMLButtonElement).click());
			expect(window.omp.prefs.set).toHaveBeenLastCalledWith("directSummaryModel", "");
			expect(trigger.textContent).toContain("Current chat model");
			await act(async () => trigger.click());
			await submitModelSearch("openrouter/vendor/summary");
			expect(window.omp.prefs.set).toHaveBeenLastCalledWith("directSummaryModel", "openrouter/vendor/summary");
		} finally {
			Reflect.deleteProperty(window.omp, "accounts");
			await act(async () => useAccountsStore.getState().reset());
		}
	});

	it.each([
		{ kind: "provider_cli", provider: "codex" },
		{ kind: "provider_cli", provider: "claude_code" },
		{ kind: "provider_cli", provider: "antigravity" },
		{ kind: "direct_api", provider: "open_ai" },
	] as const)("opens the focused host's skills alongside app controls for %j", async backend => {
		const learning = vi.fn(async () => ({
			skills: [],
			builtins: [
				{
					name: "ponytail",
					pack: "ponytail",
					scope: "builtin",
					enabled: true,
					hidden: false,
					description: "Simple solutions",
					location: "/app/momo-builtin/ponytail/skills/ponytail/SKILL.md",
				},
			],
			bots: [],
			catalog: [],
			unavailable: [],
		}));
		Reflect.set(window.omp, "bots", { learning });
		try {
			focusTab(HOST_ID);
			useTabsStore.setState(state => ({ tabs: state.tabs.map(tab => ({ ...tab, backend })) }));
			useSessionStore.setState({ status: "ready", cwd: "/repo" });
			await openSettings("tools");
			expect(query("[data-skills-hub] [data-skill=ponytail]")).not.toBeNull();
			expect(query("#setting-gui-agentControl")).not.toBeNull();
			expect(learning).toHaveBeenCalledWith("", HOST_ID, {
				op: "skillHub",
				params: { action: "list", cwd: "/repo" },
			});
		} finally {
			Reflect.deleteProperty(window.omp, "bots");
		}
	});
	it.each(["advanced", "permissions", "tools", "agent"])("opens %s safely on a Windows native tab", async section => {
		document.documentElement.dataset.platform = "win32";
		focusTab(undefined);
		useTabsStore.setState(state => ({
			tabs: state.tabs.map(tab => ({
				...tab,
				backend: { kind: "provider_cli" as const, provider: "codex" as const },
			})),
		}));
		useSessionStore.setState({ status: "ready" });
		vi.mocked(window.omp.rpc.getSettingsSchema).mockClear();
		await openSettings(section);
		expect(window.omp.rpc.getSettingsSchema).not.toHaveBeenCalled();
		expect(query('[data-settings-nav="advanced"],[data-settings-nav="permissions"]')).toBeNull();
		expect(query("[data-settings-connection-notice],#setting-steeringMode")).toBeNull();
		expect(
			query(
				section === "agent"
					? "#setting-gui-pstack"
					: section === "tools"
						? "#setting-gui-agentControl"
						: "#setting-gui-language",
			),
		).not.toBeNull();
	});
	it("keeps Momo settings editable after disconnection and reopens bridge pages when ready", async () => {
		focusTab(undefined);
		useSessionStore.setState({ status: "error" });
		await openSettings("agent");
		expect(query("[data-settings-connection-notice],#setting-steeringMode")).toBeNull();
		expect(query("#setting-gui-pstack")).not.toBeNull();
		expect(query('[data-settings-nav="advanced"]')).toBeNull();
		vi.mocked(window.omp.rpc.getSettingsSchema).mockResolvedValueOnce({
			type: "response",
			command: "get_settings_schema",
			success: true,
			data: { tabs: [], entries: [{ path: "mystery.flag", type: "boolean", value: true, advanced: true }] },
		});
		vi.mocked(window.omp.rpc.getSettings).mockResolvedValueOnce({
			type: "response",
			command: "get_settings",
			success: true,
			data: { values: {} },
		});
		await act(async () => useSessionStore.setState({ status: "ready" }));
		expect(query('[data-settings-nav="advanced"]')).not.toBeNull();
	});
});

describe("Settings for a tab on a paired host", () => {
	it.each([
		["darwin", undefined, true],
		["win32", undefined, false],
		["win32", "darwin", true],
		["darwin", "win32", false],
	] as const)("scopes Device permissions to the target (local %s, paired %s)", async (local, paired, visible) => {
		document.documentElement.dataset.platform = local;
		localPlatform = local;
		focusTab(paired ? HOST_ID : undefined, "online", paired);
		await openSettings("devicePermissions");
		expect(Boolean(query('[data-settings-nav="devicePermissions"]'))).toBe(visible);
		expect(Boolean(query("#setting-gui-macPermission-accessibility"))).toBe(visible);
		if (visible) expect(window.omp.prefs.macPermissionsStatus).toHaveBeenLastCalledWith(paired ? HOST_ID : undefined);
	});

	it.each(["darwin", "win32"])("uses the %s host’s OS on a paired web page", async platform => {
		document.documentElement.dataset.platform = "web";
		localPlatform = platform;
		focusTab(undefined);
		await openSettings("devicePermissions");
		expect(Boolean(query('[data-settings-nav="devicePermissions"]'))).toBe(platform === "darwin");
		expect(Boolean(query("#setting-gui-macPermission-screen"))).toBe(platform === "darwin");
	});

	it.each(["accounts", "accounts:add"])("offers only this device for %s from a paired web page", async section => {
		document.documentElement.dataset.platform = "web";
		focusTab(HOST_ID);
		const accountTarget = vi.fn();
		const switchTab = vi.fn(async () => {});
		const original = useTabsStore.getState().switchTab;
		const { tabs } = useTabsStore.getState();
		useTabsStore.setState({ tabs: [...tabs, { ...tabs[0], id: "local-tab", device: undefined }], switchTab });
		Object.assign(window.omp, { accountTarget });
		try {
			await openSettings(section);
			expect(accountTarget).not.toHaveBeenCalled();
			expect(
				query("[data-settings-device-switch], [data-settings-device-banner], [data-settings-section-scope]"),
			).toBeNull();
			expect(query("[data-accounts-section], [data-orchestration-section], [data-add-account-button]")).toBeNull();
			const local = query('[data-settings-device="local"]');
			expect(local?.textContent).toContain("This device");
			await act(async () => {
				(local as unknown as HTMLElement).click();
			});
			expect(switchTab).toHaveBeenCalledExactlyOnceWith("local-tab");
		} finally {
			useTabsStore.setState({ switchTab: original });
			Reflect.deleteProperty(window.omp, "accountTarget");
		}
	});

	it.each(["Run", "Settings"].flatMap(screen => [true, false].map(write => ({ screen, write }))))(
		"shows a paired computer's fast role on the phone's $screen screen (settings-write: $write)",
		async ({ screen, write }) => {
			document.documentElement.dataset.platform = "web";
			setWebRuntime({
				grants: () => (write ? ["workspace", "settings-write"] : ["workspace"]),
			} as unknown as WebRuntime);
			Reflect.set(window, "location", { search: "?shell=phone&input=touch" });
			resetShellModeForTests();
			focusTab(HOST_ID);
			const worker = { accountId: "a", modelId: "gpt-5.4" };
			const config = { ...emptyOrchestrationConfig(), worker };
			const account = {
				id: worker.accountId,
				label: "Team",
				kind: "provider_cli",
				backend: { kind: "provider_cli", provider: "codex" },
				enabled: true,
				status: { state: "ready" },
				cachedModels: [{ id: worker.modelId, name: "GPT-5.4", provider: "openai", speedModes: ["fast"] }],
			};
			const calls: unknown[] = [];
			const api = createOmpApi({
				async invoke<T>(name: string, request: unknown) {
					calls.push([name, request]);
					const { channel, args } = pairedAccountRequest(request);
					if (channel === "accounts:list") return { accounts: [account], revision: 1 } as T;
					if (channel === "orchestration:get") return { config, revision: 7 } as T;
					return { ...(args[0] as object), ok: true, revision: 8 } as T;
				},
				on: () => () => {},
				send: () => {},
			});
			Object.assign(window.omp, { accounts: api.accounts, accountTarget: api.accountTarget });
			try {
				await import("./orchestration/OrchestrationSection");
				if (screen === "Settings") {
					await openSettings("orchestration");
					expect(query(`[data-settings-device="${HOST_ID}"]`)?.getAttribute("aria-selected")).toBe("true");
					expect(query("[data-settings-section-scope=host]")?.textContent).toContain("Studio");
				} else {
					root = createRoot(document.body as unknown as globalThis.Element);
					await act(async () =>
						root?.render(
							<I18nProvider>
								<ComposerOrchestrationSection onClose={() => {}} />
							</I18nProvider>,
						),
					);
				}
				const fast = query('[data-orchestration-role="worker"] [data-role-speed-option="fast"]');
				expect(fast?.hasAttribute("disabled")).toBe(!write);
				if (write) await act(async () => (fast as unknown as HTMLElement).click());
				const device = HOST_ID;
				const expected = [
					[REMOTE_ACCOUNTS, { device, channel: "accounts:list", args: [true] }],
					[REMOTE_ACCOUNTS, { device, channel: "orchestration:get", args: [] }],
					[
						REMOTE_ACCOUNTS,
						{
							device,
							channel: "orchestration:update",
							args: [{ config: { ...config, worker: { ...worker, speed: "fast" } }, expectedRevision: 7 }],
						},
					],
				];
				expect(calls).toEqual(write ? expected : expected.slice(0, 2));
				expect(fast?.getAttribute("aria-pressed")).toBe(String(write));
			} finally {
				setWebRuntime(null as unknown as WebRuntime);
				Reflect.deleteProperty(window.omp, "accounts");
				Reflect.deleteProperty(window.omp, "accountTarget");
				Reflect.deleteProperty(window, "location");
				resetShellModeForTests();
			}
		},
	);

	it("hides remote devices on web Accounts and restores them in General", async () => {
		document.documentElement.dataset.platform = "web";
		focusTab(undefined);
		await openSettings("accounts");
		expect(query("[data-settings-device-switch]")).toBeNull();
		await act(async () => {
			(query('[data-settings-section="general"]') as unknown as HTMLElement).click();
		});
		expect(query(`[data-settings-device="${HOST_ID}"]`)).not.toBeNull();
	});

	it("names the host and tags this device's app sections in the nav", async () => {
		focusTab(HOST_ID);
		await openSettings("appearance");
		const banner = query(`[data-settings-device-banner="${HOST_ID}"]`);
		expect(banner?.textContent).toContain(
			"These are Studio's settings. App settings (appearance, shortcuts, language, updates) follow this device.",
		);
		// The device is chosen from the strip at the top of the page; the banner holds no second control for it.
		expect(banner?.querySelector("[data-device-chip], button")).toBeNull();
		expect(
			query(`[data-settings-device-switch] [data-settings-device="${HOST_ID}"]`)?.getAttribute("aria-selected"),
		).toBe("true");
		expect(["general", "appearance", "keyboard", "accounts", "orchestration"].map(navTag)).toEqual([
			true,
			true,
			true,
			false,
			false,
		]);
		// The narrow nav keeps its labels whole: the tag there is the device icon, named for screen readers.
		expect(query('[data-settings-nav="appearance"] [data-this-device-tag]')?.getAttribute("aria-label")).toBe(
			"This device",
		);
		expect(["agent", "tools", "permissions", "workspace", "connections", "updates", "advanced"].some(navTag)).toBe(
			false,
		);
		expect(query('[data-settings-nav="accounts"]')?.getAttribute("data-settings-scope")).toBe("host");
		expect(query('[data-settings-nav="orchestration"]')?.getAttribute("data-settings-scope")).toBe("host");
		// The section header says whose settings these are only while a paired host's tab is focused.
		expect(query("[data-settings-section-scope]")?.getAttribute("data-settings-section-scope")).toBe("app");
		// An app section renders as usual, with no offline notice.
		expect(query("[data-host-offline]")).toBeNull();
	});

	it.each(["accounts", "orchestration"])("prevents changes to offline %s on the selected host", async section => {
		focusTab(HOST_ID, "offline");
		await openSettings(section);
		expect(query("[data-settings-section-scope=host]")?.textContent).toContain("Studio");
		expect(query("[data-host-offline]")?.textContent).toContain("Studio is offline");
		expect(query("[data-accounts-section], [data-orchestration-section], [data-add-account-button]")).toBeNull();
	});

	it("shows an offline notice in place of the host's sections, without the omp connection banner", async () => {
		focusTab(HOST_ID, "offline");
		await openSettings("agent");
		const notice = query("[data-host-offline]");
		expect(notice?.textContent).toContain("Studio is offline");
		expect(notice?.textContent).toContain("These settings live on Studio. They show again once it reconnects.");
		expect(query("[data-settings-connection-notice]")).toBeNull();
		expect(query("#setting-steeringMode")).toBeNull();
	});

	it("names the scope of each group in a mixed section", async () => {
		focusTab(HOST_ID);
		await openSettings("connections");
		expect(
			[...document.querySelectorAll("[data-settings-group-scope]")].map(node =>
				node.getAttribute("data-settings-group-scope"),
			),
		).toEqual(["app", "host", "app"]);
	});

	it("shows Schedules as the selected host's, read from that host, and its offline notice", async () => {
		focusTab(HOST_ID);
		await openSettings("schedules");
		expect(navTag("schedules")).toBe(false);
		const scope = query("[data-settings-section-scope]");
		expect(scope?.getAttribute("data-settings-section-scope")).toBe("host");
		expect(scope?.textContent).toBe("Selected host: Studio");
		expect(window.omp.schedules.command).toHaveBeenLastCalledWith({ action: "get" }, HOST_ID);
		await act(async () => {
			root?.unmount();
		});
		focusTab(HOST_ID, "offline");
		await openSettings("schedules");
		expect(query("[data-host-offline]")?.textContent).toContain("Studio is offline");
		expect(query("[data-schedules-master]")).toBeNull();
	});

	it("keeps this device's settings available while the host is offline", async () => {
		focusTab(HOST_ID, "connecting");
		await openSettings("general");
		expect(query("#setting-gui-language")).not.toBeNull();
		expect(query(".settings-column [data-this-device-tag]")?.textContent).toBe("This device");
		// Said once, on the section's scope line, never again under each row it applies to.
		expect(Array.from(document.querySelectorAll("[data-settings-host-note]"), node => node.textContent)).toEqual([
			"Tabs on Studio follow that device's own setting.",
		]);
		expect(document.body.textContent?.split("follow that device's own setting").length).toBe(2);
		expect(query("[data-host-offline]")).toBeNull();
		expect(query("#setting-steeringMode")).toBeNull();
	});

	it("shows none of it for a tab on this device", async () => {
		focusTab(undefined);
		await openSettings("general");
		expect(query("[data-settings-device-banner]")).toBeNull();
		expect(query("[data-this-device-tag]")).toBeNull();
		expect(query("[data-host-offline]")).toBeNull();
		expect(query("[data-settings-host-note]")).toBeNull();
		expect(query("#setting-steeringMode")).toBeNull();
		// No "This device" / "Selected host" lines anywhere for a local tab.
		expect(query("[data-settings-section-scope]")).toBeNull();
		expect(query("[data-settings-group-scope]")).toBeNull();
	});

	it("is a labelled region inside the app's one main landmark, not a second main", async () => {
		focusTab(undefined);
		await openSettings("general");
		expect(query("[data-settings-page] main")).toBeNull();
		const region = query(".settings-column");
		expect(region?.tagName).toBe("SECTION");
		expect(query(`#${region?.getAttribute("aria-labelledby")}`)?.textContent).toBe("General");
	});
});

describe("A section that fails on bad data", () => {
	it("shows its own error inside the page and leaves the section list working", async () => {
		focusTab(undefined);
		// Mobile web answers with a state missing its account list: the section throws while it renders.
		const broken = readyMobileWebState({ allowedUsers: undefined as unknown as string[] });
		const bad = fakeMobileWeb(broken);
		const omp = (window as unknown as { omp: { mobileWeb: unknown } }).omp;
		const good = omp.mobileWeb;
		omp.mobileWeb = bad.api;
		const quiet = vi.spyOn(console, "error").mockImplementation(() => {});
		try {
			await openSettings("connections");
			expect(query(".settings-column")).not.toBeNull();
			expect(query("[data-settings-nav]")).not.toBeNull();
			expect(document.body.textContent).toContain("This panel crashed");
			expect(document.body.textContent).not.toContain("stopped rendering");
			// Another section is one click away and renders normally.
			await act(async () => {
				(query('[data-settings-section="appearance"]') as unknown as HTMLElement).click();
			});
			expect(document.body.textContent).not.toContain("This panel crashed");
		} finally {
			quiet.mockRestore();
			omp.mobileWeb = good;
		}
	});
});
