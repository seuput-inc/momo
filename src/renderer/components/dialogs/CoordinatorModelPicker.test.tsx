import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { RegisteredAccount } from "../../../shared/accounts";
import { emptyOrchestrationConfig } from "../../../shared/orchestration";
import { I18nProvider, loadLocale, setLanguageOverride, translate } from "../../lib/i18n";
import { FocusedRuntimeProvider } from "../../lib/tab-runtime-provider";
import { accountsOrchestrationEn, accountsOrchestrationKo } from "../../locales/accounts-orchestration";
import { useAccountsStore } from "../../stores/accounts";
import { useModelStore } from "../../stores/model";
import { useOrchestrationStore } from "../../stores/orchestration";
import { refreshAccountModels } from "../../stores/refresh-account-models";
import { useRemoteStore } from "../../stores/remote";
import { useSessionStore } from "../../stores/session";
import {
	deleteSessionRuntime,
	replacedSessionResponse,
	setFocusedSessionRuntime,
} from "../../stores/session-runtime-context";
import { ensureTabRuntime } from "../../stores/tab-runtime";
import { useTabsStore } from "../../stores/tabs";
import { useToastStore } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { CoordinatorModelPicker } from "./CoordinatorModelPicker";
import { ModelPicker } from "./ModelPicker";

const { document, window, Event, HTMLElement, Node, Element } = parseHTML("<html><body></body></html>");
// linkedom has no layout: the picker scrolls its highlighted row (the model in use on open) into view.
Reflect.set(HTMLElement.prototype, "scrollIntoView", () => {});
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Node,
	Element,
	IS_REACT_ACT_ENVIRONMENT: true,
});

let container: HTMLElement | null = null;
let root: Root | null = null;

afterEach(async () => {
	if (root) {
		await act(async () => root?.unmount());
		root = null;
	}
	container?.remove();
	container = null;
	document.body.innerHTML = "";
	Reflect.deleteProperty(window, "omp");
	useAccountsStore.getState().reset();
	useOrchestrationStore.getState().reset();
	useUiStore.setState({ modelPickerOpen: false, destination: "session", settingsTab: "general" });
	useSessionStore.setState({ isStreaming: false });
});

function mount(tabId: string | null = null, Picker = CoordinatorModelPicker) {
	container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container);
	return act(async () => {
		root?.render(
			<I18nProvider>
				<FocusedRuntimeProvider tabId={tabId}>
					<Picker />
				</FocusedRuntimeProvider>
			</I18nProvider>,
		);
	});
}

const ACCOUNTS: RegisteredAccount[] = [
	{
		id: "acct_personal",
		kind: "provider_cli",
		backend: { kind: "provider_cli", provider: "claude_code" },
		label: "Claude Personal",
		enabled: true,
		identity: { email: "personal@example.com" },
		storage: { kind: "managed_cli_home", isolated: true },
		customBaseUrl: null,
		cachedModels: [
			{ id: "claude-sonnet-4-6", name: "Claude Sonnet 4.6", provider: "anthropic", contextWindow: 200_000 },
		],
		status: { state: "ready" },
		createdAtMs: 1,
		updatedAtMs: 1,
		lastVerifiedAtMs: 1,
	},
	{
		id: "acct_work",
		kind: "provider_cli",
		backend: { kind: "provider_cli", provider: "claude_code" },
		label: "Claude Work",
		enabled: true,
		identity: { email: "work@example.com" },
		storage: { kind: "managed_cli_home", isolated: true },
		customBaseUrl: null,
		cachedModels: [{ id: "claude-opus-4-6", name: "Claude Opus 4.6", provider: "anthropic", contextWindow: 200_000 }],
		status: { state: "ready" },
		createdAtMs: 2,
		updatedAtMs: 2,
		lastVerifiedAtMs: 2,
	},
	{
		id: "acct_disabled",
		kind: "direct_api",
		backend: { kind: "direct_api", provider: "google" },
		label: "Disabled Gemini",
		enabled: false,
		identity: null,
		storage: { kind: "encrypted_secret" },
		customBaseUrl: null,
		cachedModels: [{ id: "gemini-2.5-pro", name: "Gemini 2.5 Pro", provider: "google" }],
		status: { state: "ready" },
		createdAtMs: 3,
		updatedAtMs: 3,
		lastVerifiedAtMs: 3,
	},
];

describe("CoordinatorModelPicker", () => {
	it.each([
		{ kind: "provider_cli", provider: "antigravity" },
		{ kind: "provider_cli", provider: "codex" },
		{ kind: "provider_cli", provider: "claude_code" },
		{ kind: "direct_api", provider: "open_ai" },
	] as const)("uses the local bot pane's $provider registry and scopes its controls to that pane", async backend => {
		const tab = "bot-" + backend.provider;
		const account = { ...ACCOUNTS[0], kind: backend.kind, backend };
		const model = account.cachedModels[0];
		const setSelection = vi.fn(async () => ({ ok: true }));
		const commandForTab = vi.fn(async (_id: string, command: { type: string }) => ({
			success: true,
			data:
				command.type === "set_thinking_level"
					? { thinkingConfigured: "high", thinkingLevel: "high" }
					: { model, backend, accountId: account.id, fastModeSupported: true, ultrafastSupported: true },
		}));
		Reflect.set(window, "omp", {
			accounts: { list: async () => ({ accounts: [account], revision: 1 }) },
			tabs: { setSelection },
			rpc: { commandForTab },
		});
		useTabsStore.setState({
			activeTabId: "other",
			tabs: [
				{ id: "other", kind: "agent", status: "ready", unreadDone: false, cwd: "/other", device: "paired" },
				{ id: tab, kind: "chat", status: "ready", unreadDone: false, cwd: "/project", botChatId: "bot", backend },
			],
		});
		ensureTabRuntime(tab);
		setFocusedSessionRuntime(tab);
		try {
			useModelStore.setState({
				nativeBackend: true,
				availableThinkingLevels: ["high"],
				fastModeSupported: true,
				ultrafastSupported: true,
			});
			useUiStore.setState({ modelPickerOpen: true });
			await mount(tab, ModelPicker);
			await act(async () => {
				await vi.dynamicImportSettled();
			});
			await act(async () => document.querySelector<HTMLElement>('[data-thinking-option="high"]')?.click());
			await act(async () => document.querySelector<HTMLElement>('[data-speed-option="ultrafast"]')?.click());
			await act(async () => {
				document.querySelector<HTMLElement>("[data-model-option]")?.click();
				await vi.dynamicImportSettled();
			});
			await vi.waitFor(() => expect(useUiStore.getState().modelPickerOpen).toBe(false));
			// The thinking and speed picks are fire-and-forget: wait until both reached this pane, so neither lands in the
			// next case's double (it reads `window.omp` when it sends).
			await vi.waitFor(() =>
				expect(commandForTab.mock.calls.map(([, cmd]) => cmd.type)).toEqual(
					expect.arrayContaining(["set_thinking_level", "set_ultrafast_mode"]),
				),
			);
			expect(setSelection).toHaveBeenCalledWith({
				tabId: tab,
				accountId: account.id,
				modelId: model.id,
				subProvider: null,
			});
			const types = commandForTab.mock.calls.map(([id, cmd]) => {
				expect(id).toBe(tab);
				return cmd.type;
			});
			expect(types).toEqual(expect.arrayContaining(["set_thinking_level", "set_ultrafast_mode"]));
			expect(types).not.toContain("get_providers");
		} finally {
			setFocusedSessionRuntime(null);
			// Retire this pane's runtime: anything it still sends after the case answers as replaced and never reaches
			// the next case's `commandForTab`.
			deleteSessionRuntime(tab);
			useTabsStore.getState().reset();
			await act(async () => {
				await vi.dynamicImportSettled();
			});
		}
	});
	it("refreshes live catalogs and replaces the open list", async () => {
		const account = ACCOUNTS[0];
		const updated = {
			...account,
			modelsSource: "live",
			cachedModels: [{ id: "new", name: "New live model", provider: "anthropic" }],
		};
		const verify = vi.fn(async () => ({ ok: true, account: updated }));
		const list = vi.fn(async () => ({
			accounts: [verify.mock.calls.length ? updated : account],
			revision: verify.mock.calls.length + 1,
		}));
		Reflect.set(window, "omp", { accounts: { list, verify } });
		useAccountsStore
			.getState()
			.recordTabSelection("catalog-tab", { accountId: account.id, modelId: account.cachedModels[0].id });
		useUiStore.setState({ modelPickerOpen: true });
		await mount("catalog-tab");
		await act(async () => {
			document.body.querySelector<HTMLButtonElement>("[data-model-refresh]")?.click();
		});
		expect(verify).toHaveBeenCalledWith({ id: account.id, modelsOnly: true });
		expect(document.body.textContent).toContain("New live model");
		expect(document.body.textContent).toContain("is no longer available");
		expect(document.body.textContent).not.toContain("Claude Sonnet 4.6");
	});

	it("skips shared OMP on manual refresh while refreshing isolated accounts", async () => {
		const shared: RegisteredAccount = {
			...ACCOUNTS[0],
			id: "shared",
			kind: "omp",
			backend: { kind: "omp" },
			storage: { kind: "omp_profile", isolated: false },
		};
		const verify = vi.fn(async ({ id }: { id: string }) => ({ ok: id !== shared.id }));
		Reflect.set(window, "omp", {
			accounts: { list: async () => ({ accounts: [shared, ACCOUNTS[0]], revision: 1 }), verify },
		});
		useUiStore.setState({ modelPickerOpen: true });
		await mount();
		await act(async () => document.body.querySelector<HTMLButtonElement>("[data-model-refresh]")?.click());
		expect(verify.mock.calls).toEqual([[{ id: ACCOUNTS[0].id, modelsOnly: true }]]);
	});

	it.each([
		["en", "Couldn't refresh the model list"],
		["ko", "모델 목록을 새로고침하지 못했어요"],
	] as const)("localizes a refresh failure without provider details in %s", async (lang, message) => {
		await loadLocale(lang);
		setLanguageOverride(lang);
		try {
			const account = ACCOUNTS[0];
			Reflect.set(window, "omp", {
				accounts: { verify: async () => ({ ok: false }), list: async () => ({ accounts: [account], revision: 1 }) },
			});
			useAccountsStore.setState({ accounts: [account] });
			await expect(refreshAccountModels()).rejects.toThrow(`${account.label} — ${message}`);
		} finally {
			setLanguageOverride(null);
		}
	});

	it("shows clean 0-account empty state and navigates to accounts:add", async () => {
		Reflect.set(window, "omp", {
			accounts: { list: vi.fn(async () => ({ accounts: [], revision: 1 })) },
			orchestration: { get: vi.fn(async () => ({ config: emptyOrchestrationConfig(), revision: 1 })) },
			tabs: { setSelection: vi.fn(async () => ({ ok: true })) },
		});
		useUiStore.setState({ modelPickerOpen: true });

		await mount();
		await act(async () => {});

		expect(document.body.textContent).toContain("No accounts connected yet");
		const addBtn = document.body.querySelector("[data-picker-add-account]") as HTMLButtonElement | null;
		expect(addBtn).not.toBeNull();
		await act(async () => {
			addBtn?.click();
		});
		expect(useUiStore.getState().destination).toBe("settings");
		expect(useUiStore.getState().settingsTab).toBe("accounts:add");
	});

	it("hides disabled accounts, blocks cross-account switches while streaming, and navigates footer actions", async () => {
		const setSelection = vi.fn(async () => ({ ok: true, error: null }));
		Reflect.set(window, "omp", {
			accounts: { list: vi.fn(async () => ({ accounts: ACCOUNTS, revision: 1 })) },
			orchestration: {
				get: vi.fn(async () => ({
					config: {
						...emptyOrchestrationConfig(),
						defaultCoordinator: { accountId: "acct_personal", modelId: "claude-sonnet-4-6", subProvider: null },
					},
					revision: 1,
				})),
			},
			tabs: { setSelection },
		});
		useTabsStore.setState({ activeTabId: "tab-1" });
		useSessionStore.setState({ isStreaming: true });
		useUiStore.setState({ modelPickerOpen: true });

		await mount();
		await act(async () => {});

		// Disabled account must not appear.
		expect(document.body.querySelector('[data-account-model-group="acct_disabled"]')).toBeNull();
		expect(document.body.querySelectorAll("[data-model-option]").length).toBe(2);

		// ALL options (same-account AND cross-account) are disabled while streaming.
		const personalOption = document.body.querySelector(
			'[data-model-account-id="acct_personal"]',
		) as HTMLButtonElement | null;
		const workOption = document.body.querySelector('[data-model-account-id="acct_work"]') as HTMLButtonElement | null;
		expect(personalOption).not.toBeNull();
		expect(workOption).not.toBeNull();
		expect(personalOption?.disabled).toBe(true);
		expect(workOption?.disabled).toBe(true);
		expect(setSelection).not.toHaveBeenCalled();

		// Footer Orchestration button navigates to settings orchestration.
		const orchBtn = document.body.querySelector("[data-model-picker-orchestration]") as HTMLButtonElement | null;
		expect(orchBtn).not.toBeNull();
		await act(async () => {
			orchBtn?.click();
		});
		expect(useUiStore.getState().destination).toBe("settings");
		expect(useUiStore.getState().settingsTab).toBe("orchestration");
	});

	it("lists each Antigravity family once, matches a saved effort row to it and offers every effort", async () => {
		// Rust collapses agy's `gemini-4-neon-{low,medium,high,xhigh}` rows into one family row per model.
		const agy: RegisteredAccount = {
			...ACCOUNTS[0],
			id: "acct_agy",
			backend: { kind: "provider_cli", provider: "antigravity" },
			label: "Antigravity CLI",
			modelsSource: "live",
			cachedModels: [
				{
					id: "gemini-4-neon",
					name: "Gemini 4 Neon",
					provider: "google",
					reasoningEfforts: ["low", "medium", "high", "xhigh"],
				},
				{
					id: "gemini-4-carbon",
					name: "Gemini 4 Carbon",
					provider: "google",
					reasoningEfforts: ["low", "medium", "high"],
				},
				{ id: "gemini-pro-orchestrator", name: "Orchestrator (Carbon)", provider: "google" },
			],
		} as RegisteredAccount;
		const setThinkingLevel = vi.fn(async (level: string) => ({
			type: "response",
			command: "set_thinking_level",
			success: true,
			data: { thinkingLevel: level, thinkingConfigured: level },
		}));
		Reflect.set(window, "omp", {
			accounts: { list: vi.fn(async () => ({ accounts: [agy], revision: 1 })) },
			orchestration: { get: vi.fn(async () => ({ config: emptyOrchestrationConfig(), revision: 1 })) },
			tabs: { setSelection: vi.fn(async () => ({ ok: true })) },
			rpc: { setThinkingLevel },
		});
		useTabsStore.setState({ activeTabId: "tab-agy" });
		// A selection saved before the collapse names the effort row.
		useAccountsStore
			.getState()
			.recordTabSelection("tab-agy", { accountId: "acct_agy", modelId: "gemini-4-neon-high", subProvider: null });
		useModelStore.setState({
			nativeBackend: true,
			availableThinkingLevels: ["low", "medium", "high", "xhigh"],
			thinkingLevel: "high",
			thinkingConfigured: "high",
		});
		useUiStore.setState({ modelPickerOpen: true });
		try {
			await mount();
			await act(async () => {});

			const rows = [...document.body.querySelectorAll("[data-model-option]")] as HTMLElement[];
			expect(rows.map(row => row.textContent)).toEqual([
				"Gemini 4 Neon",
				"Gemini 4 Carbon",
				"Orchestrator (Carbon)",
			]);
			expect(rows.map(row => row.getAttribute("aria-selected"))).toEqual(["true", "false", "false"]);
			expect(document.body.textContent).not.toContain(
				translate("modelPicker.retired", { model: "gemini-4-neon-high" }),
			);

			const efforts = [...document.body.querySelectorAll("[data-thinking-option]")] as HTMLElement[];
			expect(efforts.map(option => option.getAttribute("data-thinking-option"))).toEqual([
				"low",
				"medium",
				"high",
				"xhigh",
			]);
			const heldEffort = () =>
				document.body
					.querySelector("[data-thinking-option][aria-checked=true]")
					?.getAttribute("data-thinking-option");
			expect(heldEffort()).toBe("high");

			await act(async () => efforts[3]?.click());
			expect(setThinkingLevel).toHaveBeenCalledWith("xhigh");
			expect(heldEffort()).toBe("xhigh");
			// The effort row is the label and the levels alone: no caption, no raw id line under the list.
			expect(document.body.querySelector("[data-model-picker-detail]")).toBeNull();
			expect(document.body.textContent).not.toContain("gemini-4-neon");
		} finally {
			useModelStore.getState().reset();
		}
	});

	it("opens with the model in use highlighted", async () => {
		const agy: RegisteredAccount = {
			...ACCOUNTS[0],
			id: "acct_agy",
			backend: { kind: "provider_cli", provider: "antigravity" },
			label: "Antigravity CLI",
			cachedModels: [
				{
					id: "gemini-4-neon",
					name: "Gemini 4 Neon",
					provider: "google",
					reasoningEfforts: ["low", "high", "xhigh"],
				},
				{ id: "gemini-4-carbon", name: "Gemini 4 Carbon", provider: "google", reasoningEfforts: ["low", "high"] },
			],
		} as RegisteredAccount;
		Reflect.set(window, "omp", {
			accounts: { list: vi.fn(async () => ({ accounts: [agy], revision: 1 })) },
			orchestration: { get: vi.fn(async () => ({ config: emptyOrchestrationConfig(), revision: 1 })) },
			tabs: { setSelection: vi.fn(async () => ({ ok: true })) },
			rpc: { setThinkingLevel: vi.fn() },
		});
		useTabsStore.setState({ activeTabId: "tab-agy" });
		// Saved on Carbon's effort row: the second row, held at High.
		useAccountsStore
			.getState()
			.recordTabSelection("tab-agy", { accountId: "acct_agy", modelId: "gemini-4-carbon-high", subProvider: null });
		useModelStore.setState({
			nativeBackend: true,
			availableThinkingLevels: ["low", "high"],
			thinkingLevel: "high",
			thinkingConfigured: "high",
		});
		useUiStore.setState({ modelPickerOpen: true });
		try {
			await mount();
			await act(async () => {});
			const rows = [...document.body.querySelectorAll("[data-model-option]")] as HTMLElement[];
			expect(rows.map(row => row.getAttribute("aria-selected"))).toEqual(["false", "true"]);
			const listbox = document.body.querySelector("[aria-activedescendant]");
			expect(listbox?.getAttribute("aria-activedescendant")).toMatch(/-option-1$/);
		} finally {
			useModelStore.getState().reset();
		}
	});

	it("disambiguates two OMP sub-providers sharing the same model id", async () => {
		const setSelection = vi.fn(async () => ({ ok: true, error: null }));
		const ompAccount: RegisteredAccount = {
			id: "acct_omp",
			kind: "omp",
			backend: { kind: "omp" },
			label: "OMP Main",
			enabled: true,
			identity: null,
			storage: { kind: "omp_profile", isolated: true },
			customBaseUrl: null,
			cachedModels: [
				{
					id: "claude-sonnet-4-6",
					name: "Claude Sonnet 4.6",
					provider: "omp",
					subProvider: "anthropic",
					contextWindow: 200_000,
				},
				{
					id: "claude-sonnet-4-6",
					name: "Claude Sonnet 4.6",
					provider: "omp",
					subProvider: "bedrock",
					contextWindow: 200_000,
				},
			],
			status: { state: "ready" },
			createdAtMs: 1,
			updatedAtMs: 1,
			lastVerifiedAtMs: 1,
		};
		Reflect.set(window, "omp", {
			accounts: { list: vi.fn(async () => ({ accounts: [ompAccount], revision: 1 })) },
			orchestration: {
				get: vi.fn(async () => ({
					config: {
						...emptyOrchestrationConfig(),
						defaultCoordinator: {
							accountId: "acct_omp",
							modelId: "claude-sonnet-4-6",
							subProvider: "bedrock",
						},
					},
					revision: 1,
				})),
			},
			tabs: { setSelection },
		});
		useTabsStore.setState({ activeTabId: "tab-omp" });
		useUiStore.setState({ modelPickerOpen: true });

		await mount();
		await act(async () => {});

		const options = [...document.body.querySelectorAll("[data-model-option]")] as HTMLElement[];
		expect(options).toHaveLength(2);
		expect(options[0]?.getAttribute("data-model-sub-provider")).toBe("anthropic");
		expect(options[1]?.getAttribute("data-model-sub-provider")).toBe("bedrock");
		expect(options[0]?.id).not.toBe(options[1]?.id);
		expect(options[0]?.getAttribute("aria-selected")).toBe("false");
		expect(options[1]?.getAttribute("aria-selected")).toBe("true");
	});
	it.each([true, false])("refreshes the selected tab's speed when the old model supports Fast = %s", async oldFast => {
		const tab = "speed-tab";
		useTabsStore.setState({ activeTabId: tab });
		ensureTabRuntime(tab);
		setFocusedSessionRuntime(tab);
		try {
			useModelStore.setState({ fastModeSupported: oldFast, fastModeEnabled: oldFast, fastModeActive: oldFast });
			useUiStore.setState({ modelPickerOpen: true });
			const account = { ...ACCOUNTS[0], cachedModels: [ACCOUNTS[0].cachedModels[0], ACCOUNTS[1].cachedModels[0]] };
			const next = account.cachedModels[oldFast ? 0 : 1];
			useAccountsStore.getState().recordTabSelection(tab, {
				accountId: account.id,
				modelId: account.cachedModels[oldFast ? 1 : 0].id,
				subProvider: null,
			});
			Reflect.set(window, "omp", {
				accounts: { list: async () => ({ accounts: [account], revision: 1 }) },
				orchestration: {
					get: async () => ({ config: emptyOrchestrationConfig(), revision: 1 }),
					update: async ({ config }: { config: ReturnType<typeof emptyOrchestrationConfig> }) => ({
						ok: true,
						config,
						revision: 2,
					}),
				},
				tabs: { setSelection: async () => ({ ok: true }) },
				rpc: {
					commandForTab: async () => ({
						success: true,
						data: { model: next, fastModeSupported: !oldFast, fastModeEnabled: false, fastModeActive: false },
					}),
				},
			});
			await mount(tab);
			const options = document.querySelectorAll<HTMLButtonElement>("[data-model-option]");
			await act(async () => {
				options[oldFast ? 0 : 1].click();
				await vi.dynamicImportSettled();
			});
			expect(useOrchestrationStore.getState().config.defaultCoordinator).toMatchObject({
				accountId: account.id,
				modelId: next.id,
			});
			expect(useModelStore.getState()).toMatchObject({
				model: { id: next.id },
				fastModeSupported: !oldFast,
				fastModeActive: false,
				fastModeEnabled: false,
			});
			await act(async () => useUiStore.setState({ modelPickerOpen: true }));
			expect(Boolean(document.querySelector("[data-model-picker-speed]"))).toBe(!oldFast);
		} finally {
			setFocusedSessionRuntime(null);
		}
	});

	it("treats isSessionReplaced during a remote cross-provider model switch as success with zero error toast (P1-4)", async () => {
		const tab = "remote-switch-tab";
		const account = ACCOUNTS[0];
		const targetModel = account.cachedModels[0];
		useToastStore.setState({ toasts: [] });
		useRemoteStore.setState({
			state: {
				hosts: [{ deviceId: "dev-studio", name: "Studio", state: "online" }],
			} as ReturnType<typeof useRemoteStore.getState>["state"],
		});
		useTabsStore.setState({
			activeTabId: tab,
			tabs: [
				{
					id: tab,
					kind: "agent",
					status: "ready",
					unreadDone: false,
					cwd: "/remote/repo",
					device: "dev-studio",
					backend: { kind: "provider_cli", provider: "antigravity" },
				},
			],
		});
		const commandForTab = vi.fn(async (_id: string, cmd: { type: string }) => {
			if (cmd.type === "set_model") {
				return replacedSessionResponse(cmd as never);
			}
			return {
				success: true,
				data: { model: targetModel, accountId: account.id },
			};
		});
		Reflect.set(window, "omp", {
			accountTarget: () => ({
				accounts: { list: async () => ({ accounts: [account], revision: 1 }) },
				orchestration: { get: async () => ({ config: emptyOrchestrationConfig(), revision: 1 }) },
			}),
			rpc: { commandForTab },
		});
		ensureTabRuntime(tab);
		setFocusedSessionRuntime(tab);
		try {
			useUiStore.setState({ modelPickerOpen: true });
			await mount(tab);
			await vi.waitFor(() => expect(document.querySelector("[data-model-option]")).not.toBeNull());

			// Header consistency check (P2-7): remote names Model + host name (not host name alone); the host shows
			// beside the search field, the dialog's name says both.
			expect(document.querySelector("[data-model-picker-host]")?.textContent).toBe("Studio");
			expect(document.querySelector("[role=dialog]")?.getAttribute("aria-label")).toBe(
				`${accountsOrchestrationEn["modelPicker.coordinatorTitle"]} · Studio`,
			);

			await act(async () => {
				document.querySelector<HTMLElement>("[data-model-option]")?.click();
				await vi.dynamicImportSettled();
			});
			await vi.waitFor(() => expect(useUiStore.getState().modelPickerOpen).toBe(false));
			expect(useToastStore.getState().toasts.filter(toast => toast.variant === "error")).toEqual([]);
			expect(useAccountsStore.getState().selectionByTab[tab]).toEqual({
				accountId: account.id,
				modelId: targetModel.id,
				subProvider: null,
			});
		} finally {
			setFocusedSessionRuntime(null);
			useTabsStore.getState().reset();
			useRemoteStore.setState({ state: null });
			useToastStore.setState({ toasts: [] });
		}
	});

	it("shows error toast and does NOT record selection when sessionReplaced leaves old model or get_state fails (B5)", async () => {
		const tab = "remote-switch-fail-tab";
		const account = ACCOUNTS[0];
		const targetModel = account.cachedModels[0];
		const oldModel = { id: "old-model", name: "Old Model", provider: "openai" };

		for (const scenario of ["stale-model", "wrong-account", "wrong-subprovider", "read-fails"] as const) {
			useToastStore.setState({ toasts: [] });
			useAccountsStore.setState({ selectionByTab: {} });
			useRemoteStore.setState({
				state: {
					hosts: [{ deviceId: "dev-studio", name: "Studio", state: "online" }],
				} as ReturnType<typeof useRemoteStore.getState>["state"],
			});
			useTabsStore.setState({
				activeTabId: tab,
				tabs: [
					{
						id: tab,
						kind: "agent",
						status: "ready",
						unreadDone: false,
						cwd: "/remote/repo",
						device: "dev-studio",
						backend: { kind: "provider_cli", provider: "antigravity" },
					},
				],
			});
			const commandForTab = vi.fn(async (_id: string, cmd: { type: string }) => {
				if (cmd.type === "set_model") {
					return replacedSessionResponse(cmd as never);
				}
				if (scenario === "read-fails") {
					return { success: false, error: "host unreachable" };
				}
				if (scenario === "wrong-account") {
					return { success: true, data: { model: targetModel, accountId: "acct_other" } };
				}
				if (scenario === "wrong-subprovider") {
					return {
						success: true,
						data: { model: { ...targetModel, subProvider: "different-sub" }, accountId: account.id },
					};
				}
				return {
					success: true,
					data: { model: oldModel, accountId: account.id },
				};
			});
			Reflect.set(window, "omp", {
				accountTarget: () => ({
					accounts: { list: async () => ({ accounts: [account], revision: 1 }) },
					orchestration: { get: async () => ({ config: emptyOrchestrationConfig(), revision: 1 }) },
				}),
				rpc: { commandForTab },
			});
			ensureTabRuntime(tab);
			setFocusedSessionRuntime(tab);
			try {
				useUiStore.setState({ modelPickerOpen: true });
				await mount(tab);
				await vi.waitFor(() => expect(document.querySelector("[data-model-option]")).not.toBeNull());

				await act(async () => {
					document.querySelector<HTMLElement>("[data-model-option]")?.click();
					await vi.dynamicImportSettled();
				});
				await vi.waitFor(() =>
					expect(useToastStore.getState().toasts.some(toast => toast.variant === "error")).toBe(true),
				);
				// Must NOT silently close or record the unapplied selection:
				expect(useUiStore.getState().modelPickerOpen).toBe(true);
				expect(useAccountsStore.getState().selectionByTab[tab]).toBeUndefined();
				expect(commandForTab).toHaveBeenCalledWith(tab, { type: "get_state", brief: true }, undefined);
				expect(targetModel.id).not.toBe(oldModel.id);
			} finally {
				setFocusedSessionRuntime(null);
				useTabsStore.getState().reset();
				useRemoteStore.setState({ state: null });
				useToastStore.setState({ toasts: [] });
			}
		}
	});

	describe("provider tabs", () => {
		const agy = {
			...ACCOUNTS[0],
			id: "acct_agy",
			backend: { kind: "provider_cli", provider: "antigravity" },
			label: "Antigravity CLI",
			cachedModels: [
				{ id: "gemini-4-neon", name: "Gemini 4 Neon", provider: "google" },
				{ id: "gemini-4-carbon", name: "Gemini 4 Carbon", provider: "google" },
			],
		} as RegisteredAccount;
		const codex = {
			...ACCOUNTS[0],
			id: "acct_codex",
			backend: { kind: "provider_cli", provider: "codex" },
			label: "Codex CLI",
			cachedModels: [{ id: "gpt-6.2-sol", name: "GPT-6.2 Sol", provider: "openai-codex" }],
		} as RegisteredAccount;

		async function open(accounts: RegisteredAccount[], selection: { accountId: string; modelId: string }) {
			Reflect.set(window, "omp", {
				accounts: { list: vi.fn(async () => ({ accounts, revision: 1 })) },
				orchestration: { get: vi.fn(async () => ({ config: emptyOrchestrationConfig(), revision: 1 })) },
				tabs: { setSelection: vi.fn(async () => ({ ok: true })) },
			});
			useTabsStore.setState({ activeTabId: "tab-tabs" });
			useAccountsStore.getState().recordTabSelection("tab-tabs", { ...selection, subProvider: null });
			useUiStore.setState({ modelPickerOpen: true });
			await mount();
			await act(async () => {});
		}
		const tabNames = () =>
			[...document.body.querySelectorAll("[data-model-provider-tabs] [role=tab]")].map(tab => tab.textContent);
		const selectedTab = () =>
			document.body.querySelector("[data-model-provider-tabs] [aria-selected=true]")?.getAttribute("data-tab-id");
		const rowNames = () =>
			[...document.body.querySelectorAll("[data-model-option]")].map(
				row => row.querySelector(".truncate")?.textContent,
			);
		const groupHeaders = () =>
			[...document.body.querySelectorAll("[data-option-group-header]")].map(header => header.textContent);
		/** The search field's React handlers (linkedom dispatches no React change events). */
		const fieldProps = () => {
			const input = document.body.querySelector("input") as HTMLInputElement;
			const record = input as unknown as Record<string, unknown>;
			const propsKey = Object.getOwnPropertyNames(record).find(name => name.startsWith("__reactProps$"));
			return {
				input,
				props: record[propsKey ?? ""] as { onChange(event: object): void; onKeyDown(event: object): void },
			};
		};
		const typeQuery = async (value: string) => {
			const { input, props } = fieldProps();
			input.value = value;
			await act(async () => props.onChange({ target: input, currentTarget: input }));
		};
		const key = async (name: string) => {
			const { props } = fieldProps();
			await act(async () =>
				props.onKeyDown({ key: name, preventDefault() {}, nativeEvent: { isComposing: false } }),
			);
		};

		it("opens on the model in use's provider, lists only its models and switches by click and ←/→", async () => {
			await open([agy, ACCOUNTS[0], ACCOUNTS[1], codex], { accountId: "acct_work", modelId: "claude-opus-4-6" });
			expect(tabNames()).toEqual(["Antigravity", "Claude", "Codex"]);
			expect(selectedTab()).toBe("provider_cli:claude_code");
			// Two Claude accounts share the tab: each heads its rows by name, the one in use first.
			expect(rowNames()).toEqual(["Claude Opus 4.6", "Claude Sonnet 4.6"]);
			expect(groupHeaders()).toEqual(["Claude Work", "Claude Personal"]);

			await act(async () =>
				document.body.querySelector<HTMLElement>('[data-tab-id="provider_cli:antigravity"]')?.click(),
			);
			expect(selectedTab()).toBe("provider_cli:antigravity");
			expect(rowNames()).toEqual(["Gemini 4 Neon", "Gemini 4 Carbon"]);
			// One account in the tab: no header over its rows.
			expect(groupHeaders()).toEqual([]);

			await key("ArrowLeft");
			expect(selectedTab()).toBe("provider_cli:codex");
			expect(rowNames()).toEqual(["GPT-6.2 Sol"]);
			await key("ArrowRight");
			expect(selectedTab()).toBe("provider_cli:antigravity");
		});

		it("searches every provider whatever tab is chosen, and a tab click clears the search", async () => {
			await open([agy, ACCOUNTS[0], codex], { accountId: "acct_agy", modelId: "gemini-4-neon" });
			expect(selectedTab()).toBe("provider_cli:antigravity");
			await typeQuery("sol");
			expect(rowNames()).toEqual(["GPT-6.2 Sol"]);
			expect(selectedTab()).toBeUndefined();
			await typeQuery("4");
			expect(rowNames()).toEqual(["Gemini 4 Neon", "Gemini 4 Carbon", "Claude Sonnet 4.6"]);
			await act(async () => document.body.querySelector<HTMLElement>('[data-tab-id="provider_cli:codex"]')?.click());
			expect((document.body.querySelector("input") as HTMLInputElement).value).toBe("");
			expect(rowNames()).toEqual(["GPT-6.2 Sol"]);
		});

		it("shows no tab strip, badge, key hint or id line for one provider", async () => {
			await open([ACCOUNTS[0]], { accountId: "acct_personal", modelId: "claude-sonnet-4-6" });
			expect(document.body.querySelector("[data-model-provider-tabs]")).toBeNull();
			expect(groupHeaders()).toEqual([]);
			expect(rowNames()).toEqual(["Claude Sonnet 4.6"]);
			const text = document.body.querySelector("[data-coordinator-model-picker]")?.textContent ?? "";
			for (const clutter of [
				translate("accounts.kind.providerCli"),
				translate("modelPicker.keys.move"),
				translate("modelPicker.keys.pick"),
				"claude-sonnet-4-6",
			])
				expect(text).not.toContain(clutter);
			expect(document.body.querySelector("[data-model-picker-footer] kbd")).toBeNull();
			expect(document.body.querySelector("[data-model-picker-manage-accounts]")).not.toBeNull();
		});
	});

	it("removes stale Coordinator references from orchestration and model picker copy (P2-7)", () => {
		expect(accountsOrchestrationKo["orchestration.role.inheritCoordinator"]).not.toContain("조율 모델");
		expect(accountsOrchestrationKo["orchestration.role.worker.desc"]).not.toContain("조율 모델");
		expect(accountsOrchestrationKo["orchestration.role.review.desc"]).not.toContain("조율 모델");
		expect(accountsOrchestrationEn["orchestration.role.inheritCoordinator"]).not.toContain("Coordinator");
		expect(accountsOrchestrationEn["modelPicker.coordinatorTitle"]).toBe("Model");
		expect(accountsOrchestrationKo["modelPicker.coordinatorTitle"]).toBe("모델");
	});
});
