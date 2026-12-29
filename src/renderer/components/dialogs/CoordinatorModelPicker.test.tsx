import { parseHTML } from "linkedom";
import { act, Profiler } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { AccountModelDescriptor, RegisteredAccount } from "../../../shared/accounts";
import { createOmpApi } from "../../../shared/omp-api";
import { emptyOrchestrationConfig } from "../../../shared/orchestration";
import { hydrateTabSession, refreshModelState, refreshSessionState } from "../../hooks/session-hydration";
import { I18nProvider, loadLocale, setLanguageOverride, translate } from "../../lib/i18n";
import { FocusedRuntimeProvider } from "../../lib/tab-runtime-provider";
import { accountsOrchestrationEn, accountsOrchestrationKo } from "../../locales/accounts-orchestration";
import { useAccountsStore } from "../../stores/accounts";
import { useComposerStore } from "../../stores/composer";
import { useMessagesStore } from "../../stores/messages";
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
import { READY_WAIT_CAP_MS } from "../../stores/tab-ready-gate";
import { ensureTabRuntime, replaceTabRuntime } from "../../stores/tab-runtime";
import { useTabsStore } from "../../stores/tabs";
import { useToastStore } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { useUsageOverviewStore } from "../../stores/usage-overview";
import { measureFirstCommit } from "../../test-support/interaction-latency";
import { installPickerViewport } from "../../test-support/picker-viewport";
import { ComposerToolbar } from "../layout/composer/ComposerToolbar";
import { CoordinatorModelPicker } from "./CoordinatorModelPicker";
import { ModelPicker } from "./ModelPicker";

const { document, window, Event, HTMLElement, Node, Element } = parseHTML("<html><body></body></html>");
// linkedom has no layout: the picker scrolls its highlighted row (the model in use on open) into view.
Reflect.set(HTMLElement.prototype, "scrollIntoView", () => {});
installPickerViewport(HTMLElement.prototype, 28);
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

async function unmountPicker() {
	if (root) {
		await act(async () => root?.unmount());
		root = null;
	}
	container?.remove();
	container = null;
}

afterEach(async () => {
	await unmountPicker();
	// A model refresh can create a runtime for an activeTabId with no row for tabs.reset() to visit.
	const { activeTabId, reset } = useTabsStore.getState();
	if (activeTabId) deleteSessionRuntime(activeTabId);
	reset();
	document.body.innerHTML = "";
	Reflect.deleteProperty(window, "omp");
	useAccountsStore.getState().reset();
	useOrchestrationStore.getState().reset();
	useUiStore.setState({ modelPickerOpen: false, destination: "session", settingsTab: "general" });
	useSessionStore.setState({ isStreaming: false });
	useUsageOverviewStore.setState({ overview: null, device: undefined });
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
	it.each(["catalog ready", "catalog late", "concrete tab", "live alias only", "tab alias only", "resolved host"])(
		"restores a legacy Claude chat through tab status and hydration in the chip and picker (%s)",
		async scenario => {
			const tabId = "restored-claude";
			const sonnet = { id: "claude-sonnet-5-5", name: "Sonnet 5.5", provider: "anthropic" };
			const opus = { id: "claude-opus-5-5", name: "Opus 5.5", provider: "anthropic", aliases: ["default"] };
			const account = { ...ACCOUNTS[0], cachedModels: [sonnet, opus] };
			const catalog = { accounts: [account], revision: 1 };
			const expected = scenario === "concrete tab" ? sonnet : opus;
			const live =
				scenario === "resolved host"
					? opus
					: scenario === "tab alias only"
						? undefined
						: { id: "default", provider: "anthropic", name: "Default (recommended)" };
			const status = {
				tabId,
				cwd: "/bot",
				kind: "chat" as const,
				status: "ready" as const,
				sessionId: "home",
				sessionPath: "momo-journal:claude_code:home",
				accountId: account.id,
				backend: account.backend,
			};
			const commandForTab = vi.fn(async (_tab: string, command: { type: string }) => ({
				type: "response",
				command: command.type,
				success: true,
				data:
					command.type === "get_state"
						? {
								...status,
								sessionFile: status.sessionPath,
								isStreaming: false,
								todoPhases: [],
								model: live,
							}
						: { messages: [], rows: [] },
			}));
			Reflect.set(window, "omp", {
				accounts: { list: async () => catalog },
				orchestration: { get: async () => ({ config: emptyOrchestrationConfig(), revision: 1 }) },
				rpc: { commandForTab },
				prefs: { get: async () => undefined },
				events: new Proxy({}, { get: () => vi.fn(() => () => {}) }),
			});
			const tabs = useTabsStore.getState();
			if (scenario === "concrete tab") tabs.applyTabStatus({ ...status, modelId: sonnet.id });
			tabs.applyTabStatus({ ...status, modelId: scenario === "live alias only" ? undefined : "default" });
			useTabsStore.setState({ activeTabId: tabId });
			ensureTabRuntime(tabId);
			setFocusedSessionRuntime(tabId);
			try {
				const ready = scenario === "catalog ready" || scenario === "concrete tab";
				if (ready) useAccountsStore.getState().applySnapshot(catalog);
				await hydrateTabSession(tabId);
				if (ready || scenario === "resolved host") {
					expect(useModelStore.getState().model?.id).toBe(expected.id);
					expect(useAccountsStore.getState().selectionByTab[tabId]?.modelId).toBe(expected.id);
				}
				useUiStore.setState({ modelPickerOpen: true });
				const noop = () => {};
				await mount(tabId, () => (
					<>
						<ComposerToolbar
							routeReady
							touchInput={false}
							fileInputRef={{ current: null }}
							composerMode={undefined}
							queued={false}
							queueSplitCount={0}
							dictationPhase="idle"
							stoppable={false}
							hasDraft={false}
							sendDisabled
							onOpenFilePicker={noop}
							onFilesPicked={noop}
							onOpenHistory={noop}
							onOpenSkills={noop}
							onMic={noop}
							onMicDown={noop}
							onMicUp={noop}
							onStopAndSend={noop}
							onStop={noop}
							onSend={noop}
						/>
						<CoordinatorModelPicker />
					</>
				));
				expect(document.querySelector(".omp-composer-model-label")?.textContent).toBe(expected.name);
				const selected = document.querySelector('[data-model-option][aria-selected="true"]');
				expect(selected?.getAttribute("data-model-id")).toBe(expected.id);
				expect(commandForTab.mock.calls.some(([, cmd]) => cmd.type === "set_model")).toBe(false);
			} finally {
				await unmountPicker();
				setFocusedSessionRuntime(null);
				deleteSessionRuntime(tabId);
				useTabsStore.getState().reset();
			}
		},
	);

	it("drops placeholder rows, keeps real ids with placeholder labels and resolves the saved default alias", async () => {
		const row = (id: string, name: string) => ({ id, name, provider: "anthropic" });
		const opus = { ...row("claude-opus-5-5", "Default Model"), aliases: ["default"] };
		const account = {
			...ACCOUNTS[0],
			cachedModels: [
				row("@default", "Default (recommended)"),
				row("default", "Default"),
				row("기본값", "기본값"),
				row("claude-sonnet-5-5", "기본값"),
				opus,
			],
		};
		const setSelection = vi.fn(async () => ({ ok: true }));
		const commandForTab = vi.fn(async () => ({ success: true, data: { model: opus } }));
		Reflect.set(window, "omp", {
			accounts: { list: async () => ({ accounts: [account], revision: 1 }) },
			orchestration: {
				get: async () => ({
					config: {
						...emptyOrchestrationConfig(),
						defaultCoordinator: { accountId: account.id, modelId: "default" },
					},
					revision: 1,
				}),
				update: async ({ config }: { config: object }) => ({ ok: true, config, revision: 2 }),
			},
			tabs: { setSelection },
			rpc: { commandForTab },
		});
		useTabsStore.setState({ activeTabId: "legacy" });
		useUiStore.setState({ modelPickerOpen: true });
		await mount();
		const rows = [...document.querySelectorAll<HTMLElement>("[data-model-option]")];
		expect(rows.map(row => row.getAttribute("data-model-id"))).toEqual(["claude-sonnet-5-5", "claude-opus-5-5"]);
		expect(rows.map(row => row.getAttribute("aria-selected"))).toEqual(["false", "true"]);
		expect(document.body.textContent).not.toMatch(/default|기본값/i);
		expect(useAccountsStore.getState().accounts[0].cachedModels.map(m => m.name)).toEqual([
			"claude-sonnet-5-5",
			"claude-opus-5-5",
		]);
		await act(async () => {
			rows[1].click();
			// Finish the lazy role save while this test still owns window.omp.
			await vi.dynamicImportSettled();
			await vi.waitFor(() => expect(useUiStore.getState().modelPickerOpen).toBe(false));
		});
		expect(setSelection).toHaveBeenCalledWith(expect.objectContaining({ tabId: "legacy", modelId: opus.id }));
		expect(commandForTab).toHaveBeenCalledWith("legacy", { type: "get_state", brief: true }, undefined);
	});

	it.each([false, true])("focuses search only with a fine pointer (coarse=%s)", async coarse => {
		Reflect.set(window, "omp", { accounts: { list: async () => ({ accounts: ACCOUNTS, revision: 1 }) } });
		const focus = vi.spyOn(HTMLElement.prototype, "focus");
		vi.stubGlobal("matchMedia", (query: string) => ({
			matches: coarse && query === "(pointer: coarse)",
			addEventListener: () => {},
			removeEventListener: () => {},
		}));
		try {
			useUiStore.setState({ modelPickerOpen: true });
			await mount();
			const search = document.querySelector('[role="combobox"]');
			expect(search).not.toBeNull();
			expect(focus.mock.contexts.includes(search as HTMLElement)).toBe(!coarse);
			expect(
				document.querySelector("[data-model-picker-manage-accounts], [data-model-picker-orchestration]"),
			).toBeNull();
		} finally {
			vi.unstubAllGlobals();
			focus.mockRestore();
		}
	});

	it.each(["bot", "session"])("holds an idle %s send through High then Auto and ignores a stale read", async kind => {
		const tab = "effort-order";
		const account = ACCOUNTS[0]!;
		const backend = account.backend;
		const model = account.cachedModels[0]!;
		const first = Promise.withResolvers<void>();
		const read = Promise.withResolvers<void>();
		const calls: string[] = [];
		let configured = "low";
		const { rpc } = createOmpApi({
			on: () => () => {},
			send() {},
			async invoke<T>(channel: string, payload: unknown) {
				expect(channel).toBe("rpc:command-for-tab");
				const { tabId, command } = payload as { tabId: string; command: { type: string; level?: string } };
				expect(tabId).toBe(tab);
				if (command.type !== "get_settings") calls.push([command.type, command.level].filter(Boolean).join("/"));
				if (command.type === "set_thinking_level" && command.level) {
					if (command.level === "high") await first.promise;
					configured = command.level;
				}
				const thinkingConfigured = configured;
				if (command.type === "get_state") await read.promise;
				return {
					success: true,
					data: {
						model,
						backend,
						accountId: account.id,
						sessionId: "original",
						availableThinkingLevels: ["low", "medium", "high"],
						thinkingConfigured,
						thinkingLevel: thinkingConfigured === "auto" ? "medium" : thinkingConfigured,
					},
				} as T;
			},
		});
		Reflect.set(window, "omp", { accounts: { list: async () => ({ accounts: [account], revision: 1 }) }, rpc });
		useTabsStore.setState({
			activeTabId: tab,
			tabs: [
				{
					id: tab,
					kind: kind === "bot" ? "chat" : "agent",
					botChatId: kind === "bot" ? "bot" : undefined,
					status: "ready",
					unreadDone: false,
					cwd: "/project",
					backend,
				},
			],
		});
		const runtime = ensureTabRuntime(tab);
		setFocusedSessionRuntime(tab);
		try {
			useSessionStore.setState({ sessionId: "original", status: "ready" });
			useModelStore.setState({
				model,
				nativeBackend: true,
				thinkingConfigured: "auto",
				availableThinkingLevels: ["medium", "high"],
			});
			useUiStore.setState({ modelPickerOpen: true });
			await mount(tab);
			const stale = kind === "bot" ? refreshModelState(tab) : refreshSessionState(tab);
			const choose = async (level: string) =>
				act(async () => document.querySelector<HTMLElement>(`[data-thinking-option="${level}"]`)!.click());
			await choose("high");
			await choose("auto");
			const sent = runtime.command({ type: "prompt", message: "next" });
			expect(calls).toEqual(["get_state", "set_thinking_level/high"]);
			await act(async () => {
				first.resolve();
				await sent;
			});
			await act(async () => {
				read.resolve();
				await stale;
			});
			expect(calls).toEqual(["get_state", "set_thinking_level/high", "set_thinking_level/auto", "prompt"]);
			expect(useModelStore.getState().thinkingConfigured).toBe("auto");
			await unmountPicker();
			replaceTabRuntime(tab);
			setFocusedSessionRuntime(tab);
			await refreshModelState(tab);
			expect(useModelStore.getState()).toMatchObject({ thinkingConfigured: "auto", thinkingLevel: "medium" });
		} finally {
			first.resolve();
			read.resolve();
			await unmountPicker();
			setFocusedSessionRuntime(null);
		}
	});

	it.each([
		{ kind: "provider_cli", provider: "antigravity" },
		{ kind: "provider_cli", provider: "codex" },
		{ kind: "provider_cli", provider: "claude_code" },
		{ kind: "direct_api", provider: "open_ai" },
	] as const)("uses the local bot pane's $provider registry and scopes its controls to that pane", async backend => {
		const tab = `bot-${backend.provider}`;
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
			await unmountPicker();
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

	it("joins overlapping refreshes, keeps cached rows on failure and shows the successful catalog", async () => {
		const [personal, work] = ACCOUNTS;
		const updated = { ...personal, cachedModels: [{ id: "new", name: "New live model", provider: "anthropic" }] };
		const failed = Promise.withResolvers<void>();
		const verify = vi.fn(async ({ id }: { id: string }) => {
			if (id === work.id) await failed.promise;
			return { ok: true, account: updated };
		});
		const list = vi.fn(async () => ({
			accounts: verify.mock.calls.length ? [updated, work] : ACCOUNTS,
			revision: verify.mock.calls.length ? 2 : 1,
		}));
		Reflect.set(window, "omp", { accounts: { list, verify } });
		useUiStore.setState({ modelPickerOpen: true });
		await mount();
		const button = document.body.querySelector<HTMLButtonElement>("[data-model-refresh]")!;
		expect(button.getAttribute("aria-label")).toBe("Refresh models");
		await act(async () => button.click());
		expect(button.getAttribute("aria-busy")).toBe("true");
		expect(button.disabled).toBe(true);
		expect(button.querySelector('[role="status"] .animate-spin')).toBeTruthy();
		expect(document.body.textContent).toContain("Claude Sonnet 4.6");
		await act(async () => button.click());
		const joined = expect(refreshAccountModels()).rejects.toThrow("provider offline");
		await act(async () => {
			failed.reject(new Error("provider offline"));
			await joined;
		});
		expect(verify.mock.calls).toEqual([[{ id: personal.id, modelsOnly: true }], [{ id: work.id, modelsOnly: true }]]);
		expect(list).toHaveBeenCalledTimes(2);
		expect(button.hasAttribute("aria-busy")).toBe(false);
		expect(button.disabled).toBe(false);
		expect(document.body.textContent).toContain("New live model");
		expect(document.body.textContent).toContain("Claude Opus 4.6");
		useToastStore.setState({ toasts: [] });
	});

	it.each([false, true])(
		"refreshes shared OMP through a session on the chosen host when available (%s)",
		async live => {
			const shared: RegisteredAccount = {
				...ACCOUNTS[0],
				id: "shared",
				kind: "omp",
				backend: { kind: "omp" },
				storage: { kind: "omp_profile", isolated: false },
			};
			const tab = {
				id: "local",
				accountId: shared.id,
				cwd: "/project",
				kind: "agent" as const,
				status: "ready" as const,
				unreadDone: false,
			};
			useTabsStore.setState({
				activeTabId: tab.id,
				tabs: [{ ...tab, id: "paired", device: "other" }, ...(live ? [tab] : [])],
			});
			const commandForTab = vi.fn(async () => ({ success: true }));
			const verify = vi.fn(async () => ({ ok: true }));
			Reflect.set(window, "omp", {
				accounts: { list: async () => ({ accounts: [shared, ACCOUNTS[0]], revision: 1 }), verify },
				rpc: { commandForTab },
			});
			useUiStore.setState({ modelPickerOpen: true });
			await mount();
			await act(async () => document.body.querySelector<HTMLButtonElement>("[data-model-refresh]")?.click());
			expect(verify).toHaveBeenCalledWith({ id: ACCOUNTS[0].id, modelsOnly: true });
			if (live) {
				expect(commandForTab).toHaveBeenCalledExactlyOnceWith(tab.id, {
					type: "get_available_models",
					forceRefresh: true,
				});
				expect(verify).toHaveBeenCalledTimes(1);
			} else {
				expect(commandForTab).not.toHaveBeenCalled();
				expect(verify).toHaveBeenCalledWith({ id: shared.id, modelsOnly: true });
			}
		},
	);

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
			await expect(refreshAccountModels()).rejects.toThrow(`${account.identity?.email} — ${message}`);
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

	it("does not publish an expired account switch when its reply arrives late", async () => {
		const pending = Promise.withResolvers<{ ok: true }>();
		const setSelection = vi.fn(() => pending.promise);
		const update = vi.fn(async () => ({ ok: true, config: emptyOrchestrationConfig(), revision: 2 }));
		const commandForTab = vi.fn(async () => ({ success: true, data: {} }));
		Reflect.set(window, "omp", {
			accounts: { list: async () => ({ accounts: ACCOUNTS, revision: 1 }) },
			orchestration: { get: async () => ({ config: emptyOrchestrationConfig(), revision: 1 }), update },
			tabs: { setSelection },
			rpc: { commandForTab },
		});
		useTabsStore.setState({ activeTabId: "late-account" });
		useSessionStore.setState({ isStreaming: true });
		useUiStore.setState({ modelPickerOpen: true });
		await mount();
		const option = document.querySelector('[data-model-account-id="acct_work"]') as HTMLButtonElement;
		await act(async () => option.click());
		vi.useFakeTimers();
		try {
			await act(async () => useSessionStore.setState({ isStreaming: false }));
			expect(setSelection).toHaveBeenCalledOnce();
			await act(async () => {
				await vi.advanceTimersByTimeAsync(READY_WAIT_CAP_MS);
			});
			expect(useModelStore.getState().nextTurn).toBeNull();
			commandForTab.mockClear();
			await act(async () => pending.resolve({ ok: true }));
			expect(useAccountsStore.getState().selectionByTab["late-account"]).toBeUndefined();
			expect(update).not.toHaveBeenCalled();
			expect(commandForTab).not.toHaveBeenCalled();
		} finally {
			pending.resolve({ ok: true });
			vi.useRealTimers();
		}
	});

	it("hides disabled accounts and accepts a cross-account switch only for the end of the turn", async () => {
		const setSelection = vi.fn(async () => ({ ok: true, error: null }));
		Reflect.set(window, "omp", {
			accounts: { list: vi.fn(async () => ({ accounts: ACCOUNTS, revision: 1 })) },
			orchestration: {
				get: async () => ({ config: emptyOrchestrationConfig(), revision: 1 }),
				update: async ({ config }: { config: ReturnType<typeof emptyOrchestrationConfig> }) => ({
					ok: true,
					config,
					revision: 2,
				}),
			},
			tabs: { setSelection },
			rpc: { commandForTab: async () => ({ success: true, data: { model: ACCOUNTS[1].cachedModels[0] } }) },
		});
		useTabsStore.setState({ activeTabId: "tab-1" });
		useSessionStore.setState({ isStreaming: true });
		useUiStore.setState({ modelPickerOpen: true });

		await mount();
		await act(async () => {});

		// Disabled account must not appear.
		expect(document.body.querySelector('[data-account-model-group="acct_disabled"]')).toBeNull();
		expect(document.body.querySelectorAll("[data-model-option]").length).toBe(2);

		// The chip and reopened picker reflect the choice without changing the running session.
		const personalOption = document.body.querySelector(
			'[data-model-account-id="acct_personal"]',
		) as HTMLButtonElement | null;
		const workOption = document.body.querySelector('[data-model-account-id="acct_work"]') as HTMLButtonElement | null;
		expect(personalOption).not.toBeNull();
		expect(workOption).not.toBeNull();
		expect(personalOption?.disabled).toBe(false);
		expect(workOption?.disabled).toBe(false);
		await act(async () => workOption?.click());
		expect(useUiStore.getState().modelPickerOpen).toBe(false);
		expect(useAccountsStore.getState().selectionByTab["tab-1"]).toBeUndefined();
		await act(async () => useUiStore.getState().openModelPicker());
		expect(document.querySelector('[data-model-account-id="acct_work"]')?.getAttribute("aria-selected")).toBe("true");
		expect(setSelection).not.toHaveBeenCalled();
		await act(async () => {
			useSessionStore.setState({ isStreaming: false });
			await vi.dynamicImportSettled();
		});
		expect(setSelection).toHaveBeenCalledExactlyOnceWith({
			tabId: "tab-1",
			accountId: "acct_work",
			modelId: "claude-opus-4-6",
			subProvider: null,
		});
		expect(useUiStore.getState().modelPickerOpen).toBe(true);
		deleteSessionRuntime("tab-1");
	});

	it.each([true, false])(
		"keeps only the last choice on a hidden tab, including a return to the original (cancel=%s)",
		async cancel => {
			const tab = "tab-queue";
			const source = ACCOUNTS[0];
			const other = ACCOUNTS[1];
			const third = { ...other.cachedModels[0], id: "third", name: "Third", reasoningEfforts: ["low", "high"] };
			const setSelection = vi.fn(async () => ({ ok: true }));
			const commandForTab = vi.fn(async (_id: string, cmd: { type: string }) => ({
				success: true,
				data:
					cmd.type === "get_state"
						? { model: third, accountId: other.id }
						: { thinkingConfigured: "high", thinkingLevel: "high" },
			}));
			Reflect.set(window, "omp", {
				accounts: {
					list: async () => ({
						accounts: [source, { ...other, cachedModels: [...other.cachedModels, third] }],
						revision: 1,
					}),
				},
				orchestration: {
					get: async () => ({ config: emptyOrchestrationConfig(), revision: 1 }),
					update: async ({ config }: { config: ReturnType<typeof emptyOrchestrationConfig> }) => ({
						ok: true,
						config,
						revision: 2,
					}),
				},
				tabs: { setSelection },
				rpc: { commandForTab },
			});
			const info = { tabId: tab, kind: "agent" as const, cwd: "/project", status: "running" as const };
			ensureTabRuntime(tab);
			setFocusedSessionRuntime(tab);
			try {
				useTabsStore.getState().applyTabStatus(info);
				useAccountsStore
					.getState()
					.recordTabSelection(tab, { accountId: source.id, modelId: source.cachedModels[0].id });
				useUiStore.getState().openModelPicker();
				await mount(tab);
				const pick = async (id: string) => {
					await act(async () => useUiStore.getState().openModelPicker());
					await act(async () => document.querySelector<HTMLElement>(`[data-model-id="${id}"]`)?.click());
					expect(useUiStore.getState().modelPickerOpen).toBe(false);
				};
				await pick(other.cachedModels[0].id);
				await pick(cancel ? source.cachedModels[0].id : third.id);
				if (cancel) expect(useModelStore.getState().nextTurn).toBeNull();
				else {
					await act(async () => useUiStore.getState().openModelPicker());
					await act(async () => document.querySelector<HTMLElement>('[data-thinking-option="high"]')?.click());
					expect(useModelStore.getState().nextTurn?.effort).toBe("high");
				}
				expect(setSelection).not.toHaveBeenCalled();
				expect(commandForTab).not.toHaveBeenCalled();
				await unmountPicker();
				ensureTabRuntime("elsewhere");
				setFocusedSessionRuntime("elsewhere");
				useTabsStore.getState().applyTabStatus({ ...info, status: "ready" });
				await vi.dynamicImportSettled();
				if (cancel) {
					expect(setSelection).not.toHaveBeenCalled();
					expect(commandForTab).not.toHaveBeenCalled();
				} else {
					expect(setSelection).toHaveBeenCalledExactlyOnceWith({
						tabId: tab,
						accountId: other.id,
						modelId: "third",
						subProvider: null,
					});
					expect(commandForTab).toHaveBeenCalledWith(
						tab,
						{ type: "set_thinking_level", level: "high" },
						undefined,
					);
					expect(useModelStore.getState().thinkingConfigured).toBeUndefined();
				}
			} finally {
				setFocusedSessionRuntime(null);
				deleteSessionRuntime(tab);
				deleteSessionRuntime("elsewhere");
				useTabsStore.getState().reset();
			}
		},
	);

	it.each([
		["this computer", undefined, true],
		["this computer, on Antigravity", undefined, false],
		["a paired computer", "studio", true],
		["a paired computer, on Antigravity", "studio", false],
	])("a 150k chat makes room before a 100k model on %s", async (_where, device, canCompact) => {
		const tab = "long-chat";
		const source = canCompact
			? ACCOUNTS[0]
			: { ...ACCOUNTS[0], backend: { kind: "provider_cli", provider: "antigravity" } as const };
		const large = { ...source.cachedModels[0], id: "large", name: "Large" };
		const small = { ...source.cachedModels[0], id: "small", name: "Small", contextWindow: 100_000 };
		const account = { ...source, cachedModels: [large, small] };
		const sent: string[] = [];
		let tokens = 150_000;
		let live = large;
		const switched = (modelId: string) => {
			sent.push(`switch:${modelId}`);
			live = small;
		};
		const commandForTab = vi.fn(async (_id: string, cmd: { type: string; modelId?: string }) => {
			if (cmd.type === "compact") {
				sent.push("compact");
				tokens = 9_000;
			}
			if (cmd.type === "set_model") switched(cmd.modelId!);
			const turnState = { capabilities: { compact: canCompact ? "supported" : "unsupported" } };
			const contextUsage = { tokens, contextWindow: 200_000, percent: 1 };
			const run = { isStreaming: false, isCompacting: false };
			const state = { sessionId: "s1", model: live, accountId: account.id, backend: account.backend, ...run };
			return {
				type: "response",
				command: cmd.type,
				success: ["compact", "set_model", "get_state"].includes(cmd.type),
				data: cmd.type === "get_state" ? { ...state, contextUsage, turnState } : {},
			};
		});
		const accounts = { list: async () => ({ accounts: [account], revision: 1 }) };
		const orchestration = {
			get: async () => ({ config: emptyOrchestrationConfig(), revision: 1 }),
			update: async ({ config }: { config: unknown }) => ({ ok: true, config, revision: 2 }),
		};
		Reflect.set(window, "omp", {
			accounts,
			orchestration,
			accountTarget: () => ({ accounts, orchestration }),
			tabs: {
				setSelection: async ({ modelId }: { modelId: string }) => {
					switched(modelId);
					return { ok: true, error: null };
				},
			},
			rpc: { commandForTab },
		});
		if (device)
			useRemoteStore.setState({
				state: { hosts: [{ deviceId: device, name: "Studio", state: "online" }] } as ReturnType<
					typeof useRemoteStore.getState
				>["state"],
			});
		useTabsStore.setState({
			activeTabId: tab,
			tabs: [
				{
					id: tab,
					kind: "agent",
					status: "ready",
					unreadDone: false,
					cwd: "/repo",
					device,
					backend: account.backend,
					accountId: account.id,
				},
			],
		});
		ensureTabRuntime(tab);
		setFocusedSessionRuntime(tab);
		try {
			useSessionStore.setState({
				sessionId: "s1",
				status: "ready",
				canCompact,
				contextUsage: { tokens, contextWindow: 200_000, percent: 75 },
			});
			useAccountsStore.getState().recordTabSelection(tab, { accountId: account.id, modelId: large.id });
			useUiStore.setState({ modelPickerOpen: true });
			// The entry every tab opens: `ModelPicker` hands native and paired tabs to the coordinator's list.
			await mount(tab, ModelPicker);
			await vi.waitFor(() => expect(document.querySelector('[data-model-id="small"]')).not.toBeNull());
			const mark = (model: string) =>
				document.querySelector(`[data-model-id="${model}"] [data-model-compacts-first]`)?.getAttribute("title");
			expect(mark("large")).toBeUndefined();
			if (canCompact) expect(mark("small")).toContain("Compacts with the current model, then switches.");
			else expect(mark("small")).toBeUndefined();
			await act(async () => document.querySelector<HTMLElement>('[data-model-id="small"]')?.click());
			await vi.waitFor(() => expect(sent).toContain("switch:small"));
			expect(sent).toEqual(canCompact ? ["compact", "switch:small"] : ["switch:small"]);
			await vi.waitFor(() => expect(useModelStore.getState().nextTurn).toBeNull());
			expect(useUiStore.getState().modelPickerOpen).toBe(false);
			expect(useSessionStore.getState().isCompacting).toBe(false);
		} finally {
			await unmountPicker();
			setFocusedSessionRuntime(null);
			deleteSessionRuntime(tab);
			useRemoteStore.getState().reset();
			useTabsStore.getState().reset();
			useToastStore.setState({ toasts: [] });
		}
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
			expect(rows.map(row => row.querySelector(".truncate")?.textContent)).toEqual([
				"Gemini 4 Neon",
				"Gemini 4 Carbon",
				"Orchestrator (Carbon)",
			]);
			expect(rows.map(row => row.getAttribute("aria-selected"))).toEqual(["true", "false", "false"]);
			expect(document.body.textContent).not.toContain(
				translate("modelPicker.retired", { model: "gemini-4-neon-high" }),
			);

			const list = document.querySelector('[role="listbox"]');
			const thinking = document.querySelector("[data-model-picker-thinking]");
			expect(list?.className).toContain("min-h-0 flex-1 overflow-y-auto");
			expect(thinking?.classList.contains("shrink-0")).toBe(true);
			expect(thinking?.parentElement).toBe(list?.parentElement);
			const efforts = [...document.body.querySelectorAll("[data-thinking-option]")] as HTMLElement[];
			expect(efforts.map(option => option.getAttribute("data-thinking-option"))).toEqual([
				"auto",
				"low",
				"medium",
				"high",
				"xhigh",
			]);
			const heldEffort = () =>
				document.body.querySelector("[data-thinking-option][data-held]")?.getAttribute("data-thinking-option");
			expect(heldEffort()).toBe("high");

			await act(async () => efforts[4]?.click());
			expect(setThinkingLevel).toHaveBeenCalledWith("xhigh");
			expect(heldEffort()).toBe("xhigh");
			// The effort row is the label and the levels alone: no caption, no raw id line under the list.
			expect(document.body.querySelector("[data-model-picker-detail]")).toBeNull();
			expect(document.body.textContent).not.toContain("gemini-4-neon");
		} finally {
			useModelStore.getState().reset();
		}
	});

	it("lists every Claude version under its own versioned name, never a bare family or Default row", async () => {
		// The catalog the core now stores for Claude Code (2.1.336's server catalog, or its built-in family list
		// completed from the account's catalog copy): one row per model id, `default`/`opus` kept as aliases.
		const efforts = ["low", "medium", "high", "xhigh", "max"];
		const claudeModel = (id: string, name: string, aliases?: string[]): AccountModelDescriptor => ({
			id,
			name,
			provider: "anthropic",
			reasoningEfforts: efforts,
			...(aliases ? { aliases } : {}),
		});
		const claude: RegisteredAccount = {
			...ACCOUNTS[0],
			id: "acct_claude",
			label: "Claude Code",
			modelsSource: "live",
			cachedModels: [
				claudeModel("claude-opus-5-5", "Opus 5.5", ["opus", "default"]),
				claudeModel("claude-fable-5-2", "Fable 5.2", ["claude-fable-5-2[1m]"]),
				claudeModel("claude-sonnet-5-5", "Sonnet 5.5", ["sonnet"]),
				claudeModel("claude-haiku-5-5", "Haiku 5.5", ["haiku"]),
				claudeModel("claude-fable-5-1", "Fable 5.1"),
				claudeModel("claude-haiku-4-5-20251001", "Haiku 4.5"),
				claudeModel("claude-sonnet-5", "Sonnet 5"),
				claudeModel("claude-opus-5", "Opus 5"),
			],
		} as RegisteredAccount;
		const agy: RegisteredAccount = {
			...ACCOUNTS[0],
			id: "acct_agy",
			backend: { kind: "provider_cli", provider: "antigravity" },
			label: "Antigravity CLI",
			createdAtMs: 5,
			cachedModels: [{ id: "gemini-4-neon", name: "Gemini 4 Neon", provider: "google" }],
		} as RegisteredAccount;
		Reflect.set(window, "omp", {
			accounts: { list: vi.fn(async () => ({ accounts: [claude, agy], revision: 1 })) },
			orchestration: { get: vi.fn(async () => ({ config: emptyOrchestrationConfig(), revision: 1 })) },
			tabs: { setSelection: vi.fn(async () => ({ ok: true })) },
			rpc: { setThinkingLevel: vi.fn() },
		});
		useTabsStore.setState({ activeTabId: "tab-claude" });
		// A chat saved on Claude Code's `default` alias.
		useAccountsStore
			.getState()
			.recordTabSelection("tab-claude", { accountId: "acct_claude", modelId: "default", subProvider: null });
		useUiStore.setState({ modelPickerOpen: true });
		await mount();
		await act(async () => {});

		const rows = [...document.body.querySelectorAll("[data-model-option]")] as HTMLElement[];
		const names = rows.map(row => row.querySelector(".truncate")?.textContent);
		expect(names).toEqual([
			"Opus 5.5",
			"Fable 5.2",
			"Sonnet 5.5",
			"Haiku 5.5",
			"Fable 5.1",
			"Haiku 4.5",
			"Sonnet 5",
			"Opus 5",
		]);
		for (const name of names) {
			expect(name).toMatch(/^(Opus|Fable|Sonnet|Haiku) \d+(\.\d+)?$/);
			expect(name).not.toMatch(/Default/);
		}
		// The chat saved on `default` reads as Opus 5.5, the model it runs.
		expect(rows.map(row => row.getAttribute("aria-selected"))).toEqual([
			"true",
			"false",
			"false",
			"false",
			"false",
			"false",
			"false",
			"false",
		]);
		// Provider tabs stay (two providers), with no raw id line or CLI badge under the list.
		expect(document.body.querySelectorAll("[role=tab]").length).toBe(2);
		expect(document.body.querySelector("[data-model-picker-detail]")).toBeNull();
		expect(document.body.textContent).not.toContain("claude-opus-5-5");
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

	it("groups OMP and native routes into one model and retains the available sign-in across tabs", async () => {
		const setSelection = vi.fn(async () => ({ ok: true, error: null }));
		const sonnet = { id: "claude-sonnet-4-6", name: "Claude Sonnet 4.6", provider: "omp", contextWindow: 200_000 };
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
				{ ...sonnet, subProvider: "anthropic" },
				{ ...sonnet, subProvider: "bedrock" },
				{ id: "gpt-6.2", name: "GPT-6.2", provider: "omp", subProvider: "openai" },
				{ id: "gemini-4-neon", name: "Gemini 4 Neon", provider: "omp", subProvider: "google" },
			],
			status: { state: "ready" },
			createdAtMs: 1,
			updatedAtMs: 1,
			lastVerifiedAtMs: 1,
		};
		Reflect.set(window, "omp", {
			accounts: { list: vi.fn(async () => ({ accounts: [ompAccount, ACCOUNTS[0]], revision: 1 })) },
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

		const tabs = [...document.body.querySelectorAll("[data-model-provider-tabs] [role=tab]")] as HTMLElement[];
		expect(tabs.map(tab => tab.getAttribute("data-tab-id"))).toEqual(["anthropic", "bedrock", "google", "openai"]);
		expect(tabs.map(tab => tab.querySelector(".truncate")?.textContent)).toEqual([
			"Anthropic",
			"Bedrock",
			"Google",
			"OpenAI",
		]);
		const selected = () =>
			document.body.querySelector("[data-model-provider-tabs] [aria-selected=true]")?.getAttribute("data-tab-id");
		expect(selected()).toBe("bedrock");
		let options = [...document.body.querySelectorAll("[data-model-option]")] as HTMLElement[];
		expect(options.map(option => option.getAttribute("data-model-sub-provider"))).toEqual(["bedrock"]);
		expect(options[0]?.getAttribute("aria-selected")).toBe("true");

		await act(async () => document.body.querySelector<HTMLElement>('[data-tab-id="anthropic"]')?.click());
		options = [...document.body.querySelectorAll("[data-model-option]")] as HTMLElement[];
		expect(options.map(option => option.getAttribute("data-model-sub-provider"))).toEqual(["bedrock"]);
		expect(options[0]?.getAttribute("aria-selected")).toBe("true");
		await act(async () => options[0]?.click());
		expect(setSelection).toHaveBeenCalledWith({
			tabId: "tab-omp",
			accountId: "acct_omp",
			modelId: "claude-sonnet-4-6",
			subProvider: "bedrock",
		});
	});

	it("tells an alias from its dated snapshot by the date, listing both and no two rows alike", async () => {
		const ompAccount: RegisteredAccount = {
			id: "acct_omp",
			kind: "omp",
			backend: { kind: "omp" },
			label: "OMP",
			enabled: true,
			identity: null,
			storage: { kind: "omp_profile", isolated: false },
			customBaseUrl: null,
			cachedModels: [
				{ id: "claude-opus-4-5", name: "Claude Opus 4.5", provider: "anthropic", subProvider: "anthropic" },
				{
					id: "claude-opus-4-5-20251101",
					name: "Claude Opus 4.5",
					provider: "anthropic",
					subProvider: "anthropic",
				},
				{ id: "claude-haiku-4-5", name: "Claude Haiku 4.5", provider: "anthropic", subProvider: "anthropic" },
				{
					id: "claude-haiku-4-5-20251001",
					name: "Claude Haiku 4.5",
					provider: "anthropic",
					subProvider: "anthropic",
				},
				{ id: "claude-sonnet-5-5", name: "Claude Sonnet 5.5", provider: "anthropic", subProvider: "anthropic" },
			],
			status: { state: "ready" },
			createdAtMs: 1,
			updatedAtMs: 1,
			lastVerifiedAtMs: 1,
		};
		Reflect.set(window, "omp", {
			accounts: { list: vi.fn(async () => ({ accounts: [ompAccount], revision: 1 })) },
			orchestration: { get: vi.fn(async () => ({ config: emptyOrchestrationConfig(), revision: 1 })) },
			tabs: { setSelection: vi.fn(async () => ({ ok: true, error: null })) },
		});
		useTabsStore.setState({ activeTabId: "tab-dated" });
		useUiStore.setState({ modelPickerOpen: true });

		await mount();
		await act(async () => {});

		const options = [...document.body.querySelectorAll("[data-model-option]")] as HTMLElement[];
		const texts = options.map(option => option.querySelector(".truncate")?.parentElement?.textContent);
		// Item 197 keeps both concrete ids: a pinned snapshot is still a choice, told apart by its date.
		expect(texts).toEqual([
			"Claude Opus 4.5",
			"Claude Opus 4.52025-11-01",
			"Claude Haiku 4.5",
			"Claude Haiku 4.52025-10-01",
			"Claude Sonnet 5.5",
		]);
		expect(new Set(texts).size).toBe(texts.length);
		expect(options[1]?.querySelector("[data-model-suffix]")?.textContent).toBe("2025-11-01");
		expect(options[0]?.querySelector("[data-model-suffix]")).toBeNull();
	});

	it("shows no tab strip for an OMP account running one sub-provider alone", async () => {
		const ompAccount = {
			...ACCOUNTS[0],
			id: "acct_omp",
			kind: "omp",
			backend: { kind: "omp" },
			storage: { kind: "omp_profile", isolated: true },
			cachedModels: [
				{ id: "claude-sonnet-4-6", name: "Claude Sonnet 4.6", provider: "omp", subProvider: "anthropic" },
				{ id: "claude-opus-4-6", name: "Claude Opus 4.6", provider: "omp", subProvider: "anthropic" },
			],
		} as RegisteredAccount;
		Reflect.set(window, "omp", {
			accounts: { list: vi.fn(async () => ({ accounts: [ompAccount], revision: 1 })) },
			orchestration: { get: vi.fn(async () => ({ config: emptyOrchestrationConfig(), revision: 1 })) },
			tabs: { setSelection: vi.fn(async () => ({ ok: true })) },
		});
		useTabsStore.setState({ activeTabId: "tab-omp-one" });
		useUiStore.setState({ modelPickerOpen: true });
		await mount();
		await act(async () => {});
		expect(document.body.querySelector("[data-model-provider-tabs]")).toBeNull();
		expect(document.body.querySelectorAll("[data-model-option]").length).toBe(2);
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

	it("follows only the open picker's host as discovery finishes, without probing again", async () => {
		const device = "desktop";
		const tab = "paired-catalog";
		const opening = Promise.withResolvers<unknown>();
		const reading = Promise.withResolvers<unknown>();
		const list = vi
			.fn()
			.mockReturnValueOnce(opening.promise)
			.mockReturnValueOnce(reading.promise)
			.mockResolvedValue({ accounts: [ACCOUNTS[1]], revision: 3 });
		const listeners = new Set<(data: unknown) => void>();
		const api = createOmpApi({
			on(channel, listener) {
				if (channel === "remote:accounts-changed") listeners.add(listener);
				return () => listeners.delete(listener);
			},
			send() {},
			invoke: list,
		});
		const notify = (host: string) => {
			for (const listener of listeners) listener({ device: host });
		};
		Reflect.set(window, "omp", { events: api.events, accountTarget: api.accountTarget });
		useRemoteStore.setState({
			state: { hosts: [{ deviceId: device, name: "Desktop", state: "online" }] } as ReturnType<
				typeof useRemoteStore.getState
			>["state"],
		});
		useTabsStore.setState({
			activeTabId: tab,
			tabs: [{ id: tab, device, cwd: "/repo", kind: "agent", status: "starting", unreadDone: false }],
		});
		try {
			await mount(tab);
			expect(listeners.size).toBe(0);
			await act(async () => useUiStore.setState({ modelPickerOpen: true }));
			await act(async () => notify("other"));
			expect(list).toHaveBeenCalledTimes(1);
			await act(async () => {
				notify(device);
				notify(device);
			});
			expect(list).toHaveBeenCalledTimes(2);
			await act(async () => {
				notify(device);
				notify(device);
				reading.resolve({ accounts: [ACCOUNTS[0]], revision: 2 });
			});
			await act(async () => opening.resolve({ accounts: [ACCOUNTS[0]], revision: 1 }));
			expect(list.mock.calls).toEqual(
				[[true], [], []].map(args => ["remote:accounts", { device, channel: "accounts:list", args }]),
			);
			expect(document.body.textContent).toContain("Claude Opus 4.6");
			expect(document.body.textContent).not.toContain("Claude Sonnet 4.6");
			expect(useAccountsStore.getState().loaded).toBe(false);
			await act(async () => useUiStore.setState({ modelPickerOpen: false }));
			expect(listeners.size).toBe(0);
		} finally {
			await unmountPicker();
			useRemoteStore.getState().reset();
		}
	});

	it("loads live effort with the paired catalog and ignores both replies from a retired connection", async () => {
		const tab = "reconnected-picker";
		const device = "studio";
		const link = (state: "online" | "offline") =>
			useRemoteStore.setState({
				state: { hosts: [{ deviceId: device, name: "Studio", state }] } as ReturnType<
					typeof useRemoteStore.getState
				>["state"],
			});
		const oldCatalog = Promise.withResolvers<unknown>();
		const oldState = Promise.withResolvers<unknown>();
		const account = ACCOUNTS[1];
		const list = vi
			.fn()
			.mockReturnValueOnce(oldCatalog.promise)
			.mockResolvedValue({ accounts: [account], revision: 1 });
		const commandForTab = vi
			.fn()
			.mockReturnValueOnce(oldState.promise)
			.mockResolvedValue({
				success: true,
				data: {
					model: account.cachedModels[0],
					accountId: account.id,
					backend: account.backend,
					availableThinkingLevels: ["medium", "high"],
					thinkingConfigured: "high",
				},
			});
		Reflect.set(window, "omp", { accountTarget: () => ({ accounts: { list } }), rpc: { commandForTab } });
		link("online");
		useTabsStore.setState({
			activeTabId: tab,
			tabs: [{ id: tab, device, cwd: "/repo", kind: "agent", status: "ready", unreadDone: false }],
		});
		ensureTabRuntime(tab);
		setFocusedSessionRuntime(tab);
		try {
			useUiStore.setState({ modelPickerOpen: true });
			await mount(tab);
			expect(list).toHaveBeenCalledTimes(1);
			expect(commandForTab).toHaveBeenCalledWith(tab, { type: "get_state", brief: true }, undefined);
			await act(async () => link("offline"));
			await act(async () => link("online"));
			await vi.waitFor(() => expect(document.querySelector('[data-thinking-option="high"]')).not.toBeNull());
			await act(async () => {
				oldCatalog.resolve({ accounts: [ACCOUNTS[0]], revision: 99 });
				oldState.resolve({
					success: true,
					data: { accountId: ACCOUNTS[0].id, model: ACCOUNTS[0].cachedModels[0] },
				});
			});
			expect(document.body.textContent).toContain(account.cachedModels[0].name);
			expect(useModelStore.getState().accountId).toBe(account.id);
			expect(useModelStore.getState().thinkingConfigured).toBe("high");
		} finally {
			setFocusedSessionRuntime(null);
			useRemoteStore.getState().reset();
			useTabsStore.getState().reset();
		}
	});

	it.each([
		{ streaming: false, replacedReply: true, speed: false },
		{ streaming: true, replacedReply: true, speed: false },
		{ streaming: false, replacedReply: false, speed: false },
		{ streaming: true, replacedReply: false, speed: false },
		{ streaming: false, replacedReply: false, speed: true },
		{ streaming: true, replacedReply: false, speed: true },
	])(
		"verifies a remote cross-provider handoff before applying effort (streaming=$streaming, replacedReply=$replacedReply, speed=$speed)",
		async ({ streaming, replacedReply, speed }) => {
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
				activeTabId: replacedReply ? tab : "other-tab",
				tabs: [
					{
						id: "other-tab",
						kind: "agent",
						status: "ready",
						unreadDone: false,
						cwd: "/remote/other",
						device: "dev-studio",
					},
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
			const handoff = Promise.withResolvers<void>();
			const receipt = Promise.withResolvers<void>();
			const speedReceipt = Promise.withResolvers<void>();
			let speedPick: Promise<void> | undefined;
			const commandForTab = vi.fn(async (id: string, cmd: { type: string }) => {
				if (id === "other-tab" && cmd.type === "prompt") return { success: true };
				expect(id).toBe(tab);
				if (cmd.type === "set_model") {
					if (replacedReply) {
						if (streaming) {
							replaceTabRuntime(tab);
							setFocusedSessionRuntime(tab);
						}
						return replacedSessionResponse(cmd as never);
					}
					if (!streaming) await handoff.promise;
					replaceTabRuntime(tab, {
						tabId: tab,
						device: "dev-studio",
						kind: "agent",
						cwd: "/remote/repo",
						status: "ready",
						accountId: account.id,
						backend: account.backend,
					});
					setFocusedSessionRuntime(tab);
					return { success: true };
				}
				if (cmd.type === "set_fast_mode") {
					await speedReceipt.promise;
					return { success: true, data: { enabled: true, active: true } };
				}
				if (cmd.type === "set_thinking_level") {
					await receipt.promise;
					return { success: true, data: { thinkingConfigured: "high", thinkingLevel: "high" } };
				}
				return {
					success: true,
					data: {
						model: targetModel,
						accountId: account.id,
						thinkingConfigured: "medium",
						thinkingLevel: "medium",
					},
				};
			});
			Reflect.set(window, "omp", {
				accountTarget: () => ({
					accounts: { list: async () => ({ accounts: [account], revision: 1 }) },
					orchestration: { get: async () => ({ config: emptyOrchestrationConfig(), revision: 1 }) },
				}),
				rpc: { commandForTab },
			});
			const other = ensureTabRuntime("other-tab");
			ensureTabRuntime(tab);
			setFocusedSessionRuntime(tab);
			try {
				useSessionStore.setState({ isStreaming: streaming });
				useModelStore.setState({ availableThinkingLevels: ["medium", "high"], thinkingConfigured: "medium" });
				useUiStore.setState({ modelPickerOpen: true });
				await mount(tab);
				await vi.waitFor(() => expect(document.querySelector("[data-model-option]")).not.toBeNull());

				// Header consistency check (P2-7): remote names Model + host name (not host name alone); the host shows
				// beside the search field, the dialog's name says both.
				expect(document.querySelector("[data-model-picker-host]")?.textContent).toBe("Studio");
				expect(document.querySelector("[role=dialog]")?.getAttribute("aria-label")).toBe(
					`${accountsOrchestrationEn["modelPicker.coordinatorTitle"]} · Studio`,
				);

				if (streaming)
					await act(async () => document.querySelector<HTMLElement>('[data-thinking-option="high"]')?.click());
				await act(async () => {
					document.querySelector<HTMLElement>("[data-model-option]")?.click();
					await vi.dynamicImportSettled();
				});
				if (!streaming && !replacedReply) {
					await act(async () => document.querySelector<HTMLElement>('[data-thinking-option="high"]')!.click());
					expect(useModelStore.getState().nextTurn?.effort).toBe("high");
				}
				if (speed) {
					await act(async () => {
						speedPick = useModelStore.getState().setSpeedMode("fast");
					});
				}
				if (!streaming && !replacedReply) {
					await act(async () => handoff.resolve());
				}
				await vi.waitFor(() => expect(useUiStore.getState().modelPickerOpen).toBe(false));
				if (streaming) {
					expect(commandForTab).not.toHaveBeenCalled();
					await act(async () => useSessionStore.setState({ isStreaming: false }));
				}
				if (replacedReply && !streaming) {
					expect(commandForTab.mock.calls.map(([, cmd]) => cmd.type)).toEqual([
						"set_model",
						"get_state",
						"get_state",
					]);
				} else {
					const sent = ensureTabRuntime(tab).command({ type: "prompt", message: "next" });
					expect(commandForTab.mock.calls.map(([, cmd]) => cmd.type)).toEqual([
						"set_model",
						"get_state",
						"get_state",
						"set_thinking_level",
					]);
					expect(commandForTab).toHaveBeenLastCalledWith(
						tab,
						{ type: "set_thinking_level", level: "high" },
						undefined,
					);
					// A separate session on the same host can send through its own gate.
					await other.command({ type: "prompt", message: "other" });
					expect(commandForTab).toHaveBeenLastCalledWith(
						"other-tab",
						{ type: "prompt", message: "other" },
						undefined,
					);
					await act(async () => {
						receipt.resolve();
						if (speed) {
							await vi.waitFor(() =>
								expect(commandForTab).toHaveBeenLastCalledWith(
									tab,
									{ type: "set_fast_mode", enabled: true },
									undefined,
								),
							);
							speedReceipt.resolve();
						}
						await Promise.all([speedPick, sent]);
					});
					expect(commandForTab).toHaveBeenLastCalledWith(tab, { type: "prompt", message: "next" }, undefined);
					expect(useModelStore.getState().thinkingConfigured).toBe("high");
					if (speed) expect(useModelStore.getState().fastModeEnabled).toBe(true);
				}
				expect(useToastStore.getState().toasts.filter(toast => toast.variant === "error")).toEqual([]);
				expect(useAccountsStore.getState().selectionByTab[tab]).toEqual({
					accountId: account.id,
					modelId: targetModel.id,
					subProvider: null,
				});
			} finally {
				await unmountPicker();
				setFocusedSessionRuntime(null);
				useTabsStore.getState().reset();
				useRemoteStore.setState({ state: null });
				useToastStore.setState({ toasts: [] });
			}
		},
	);

	it.each([
		["the paired computer's own usage", "dev-studio", "b"],
		["no usage while the store holds another computer's", "dev-other", "a"],
	])("Auto on a paired computer's tab reads %s", async (_, usageDevice, expected) => {
		const tab = "remote-auto-tab";
		const opus = { id: "claude-opus-5-5", name: "Opus 5.5", provider: "anthropic" };
		const sonnet = { id: "claude-sonnet-5-5", name: "Sonnet 5.5", provider: "anthropic" };
		const remote = (id: string, label: string) =>
			({ ...ACCOUNTS[0], id, label, cachedModels: [opus, sonnet] }) as RegisteredAccount;
		const window5h = (used: number) => ({
			id: "5h",
			kind: "five_hour",
			label: "",
			used,
			status: used >= 1 ? "exhausted" : "ok",
		});
		useUsageOverviewStore.setState({
			device: usageDevice,
			overview: {
				entries: [
					{ accountId: "a", state: { state: "ok" }, peak: 1, windows: [window5h(1)] },
					{ accountId: "b", state: { state: "ok" }, peak: 0.3, windows: [window5h(0.3)] },
				],
			} as never,
		});
		useRemoteStore.setState({
			state: { hosts: [{ deviceId: "dev-studio", name: "Studio", state: "online" }] } as ReturnType<
				typeof useRemoteStore.getState
			>["state"],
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
					backend: { kind: "provider_cli", provider: "claude_code" },
				},
			],
		});
		const commandForTab = vi.fn(async (_id: string, _cmd: { type: string }) => ({
			success: true,
			data: { model: opus, accountId: "a" },
		}));
		Reflect.set(window, "omp", {
			accountTarget: () => ({
				accounts: {
					list: async () => ({
						accounts: [remote("a", "Claude Code (개인)"), remote("b", "Claude Code (회사)")],
						revision: 1,
					}),
				},
				orchestration: { get: async () => ({ config: emptyOrchestrationConfig(), revision: 1 }) },
			}),
			rpc: { commandForTab },
		});
		ensureTabRuntime(tab);
		setFocusedSessionRuntime(tab);
		try {
			useModelStore.setState({ model: opus as never, accountId: "a" });
			useUiStore.setState({ modelPickerOpen: true });
			await mount(tab);
			await vi.waitFor(() => expect(document.querySelector("[data-model-option]")).not.toBeNull());
			await act(async () => {
				[...document.querySelectorAll<HTMLElement>("[data-model-option]")]
					.find(row => row.querySelector(".truncate")?.textContent === "Sonnet 5.5")
					?.click();
				await vi.dynamicImportSettled();
			});
			const setModel = commandForTab.mock.calls.map(([, cmd]) => cmd).find(cmd => cmd.type === "set_model");
			expect(setModel).toMatchObject({ accountId: expected, modelId: sonnet.id });
		} finally {
			setFocusedSessionRuntime(null);
			useTabsStore.getState().reset();
			useRemoteStore.setState({ state: null });
			useModelStore.getState().reset();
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
				await unmountPicker();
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

		it.each([
			"success first",
			"refusal first",
			"wrong account",
			"wrong route",
			"missing owner",
			"wrong model",
			"explicit account mismatch",
			"explicit route mismatch",
			"wrong backend",
		])("reconciles a late stock OMP success with the pool owner and the live route (%s)", async scenario => {
			const tab = "late-omp";
			const [a, b] = agy.cachedModels;
			const account: RegisteredAccount = {
				...agy,
				id: "stock",
				kind: "omp",
				backend: { kind: "omp" },
				storage: { kind: "omp_profile", isolated: true },
				cachedModels: [a, b].map(model => ({ ...model, subProvider: model.provider })),
			};
			const first = Promise.withResolvers<{ ok: boolean }>();
			const second = Promise.withResolvers<{ ok: boolean }>();
			const setSelection = vi.fn(({ modelId }: { modelId: string }) =>
				modelId === a.id ? first.promise : second.promise,
			);
			const sends: string[] = [];
			Reflect.set(window, "omp", {
				accounts: { list: async () => ({ accounts: [account], revision: 1 }) },
				orchestration: { get: async () => ({ config: emptyOrchestrationConfig(), revision: 1 }) },
				tabs: { setSelection },
				rpc: {
					commandForTab: async (_tab: string, cmd: { type: string; message?: string }) => {
						if (cmd.type === "prompt") sends.push(cmd.message!);
						// Stock reports neither an account id nor a separate sub-provider.
						return {
							success: true,
							data: {
								accountId: scenario === "explicit account mismatch" ? "other" : undefined,
								backend: scenario === "wrong backend" ? agy.backend : undefined,
								model: {
									id: scenario === "wrong model" ? b.id : a.id,
									provider: scenario === "wrong route" ? "another" : a.provider,
									subProvider: scenario === "explicit route mismatch" ? "another" : undefined,
								},
							},
						};
					},
				},
			});
			useTabsStore.setState({
				activeTabId: tab,
				tabs: [
					{
						id: tab,
						kind: "agent",
						cwd: "/repo",
						status: "ready",
						unreadDone: false,
						backend: account.backend,
						accountId:
							scenario === "missing owner" ? undefined : scenario === "wrong account" ? "other" : account.id,
					},
				],
			});
			const runtime = ensureTabRuntime(tab);
			setFocusedSessionRuntime(tab);
			useModelStore.setState({ model: b });
			useUiStore.setState({ modelPickerOpen: true });
			await mount(tab);
			const pick = (id: string) =>
				act(async () => document.querySelector<HTMLButtonElement>(`[data-model-id="${id}"]`)!.click());
			vi.useFakeTimers();
			try {
				await pick(a.id);
				await act(async () => {
					await vi.advanceTimersByTimeAsync(READY_WAIT_CAP_MS);
				});
				await pick(b.id);
				expect(setSelection).toHaveBeenCalledTimes(2);
				const success = () => act(async () => first.resolve({ ok: true }));
				const refusal = () => act(async () => second.resolve({ ok: false }));
				if (scenario === "success first") {
					await success();
					await refusal();
				} else {
					await refusal();
					await success();
				}
				expect(sends).toEqual([]);
				const direct = runtime.command({ type: "prompt", message: "next" });
				if (scenario === "success first" || scenario === "refusal first") {
					await expect(direct).resolves.toMatchObject({ success: true });
					expect(sends).toEqual(["next"]);
				} else {
					await expect(direct).rejects.toThrow("model_selection_unconfirmed");
					expect(sends).toEqual([]);
				}
			} finally {
				vi.useRealTimers();
			}
		});

		it.each([
			"lost receipt",
			"late commit",
			"late reconciliation",
			"remote timeout",
			"late state",
			"refused",
			"disconnected",
			"slow default save",
			"refresh refused",
		])("settles an idle Neon to Codex pick before sending (%s)", async scenario => {
			const tab = "idle-selection";
			const device = scenario === "disconnected" || scenario === "remote timeout" ? "studio" : undefined;
			const link = (state: "online" | "offline") =>
				useRemoteStore.setState({
					state: { hosts: [{ deviceId: "studio", name: "Studio", state }] } as ReturnType<
						typeof useRemoteStore.getState
					>["state"],
				});
			const receipt = Promise.withResolvers<{ ok: boolean; error?: string }>();
			const stale = Promise.withResolvers<unknown>();
			const save = Promise.withResolvers<void>();
			const update = vi.fn(async ({ config }: { config: object }) => {
				if (scenario === "slow default save") await save.promise;
				return { ok: true, config, revision: 2 };
			});
			const [neon, carbon] = agy.cachedModels;
			const [destination] = codex.cachedModels;
			const next = { accountId: agy.id, modelId: carbon.id, subProvider: null };
			let live = neon;
			const setSelection = vi.fn(async ({ modelId }: { modelId: string }) => {
				if (modelId === destination.id) return receipt.promise;
				expect(modelId).toBe(carbon.id);
				live = carbon;
				return { ok: true };
			});
			const sends: string[] = [];
			const commandForTab = vi.fn(async (_id: string, cmd: { type: string; modelId?: string }) => {
				if (cmd.type === "set_model") {
					if (cmd.modelId === destination.id)
						return receipt.promise.then(() =>
							scenario === "remote timeout"
								? { success: false, code: "remote_timeout", error: "timeout" }
								: { success: true },
						);
					live = carbon;
					return { success: true };
				}
				if (cmd.type === "prompt") sends.push(`${live === destination ? codex.id : agy.id}/${live.id}`);
				if (cmd.type === "get_state" && live === destination) {
					if (scenario === "late state" || scenario === "late reconciliation") return stale.promise;
					if (scenario === "refresh refused") return { success: false, error: "unavailable" };
					return { success: true, data: { model: live, accountId: codex.id, backend: codex.backend } };
				}
				return {
					success: true,
					data: { model: live, accountId: agy.id, backend: agy.backend, availableThinkingLevels: ["high"] },
				};
			});
			const accounts = { list: async () => ({ accounts: [agy, codex], revision: 1 }) };
			Reflect.set(window, "omp", {
				accounts,
				accountTarget: () => ({ accounts }),
				tabs: { setSelection },
				rpc: { commandForTab },
				orchestration: {
					get: async () => ({ config: emptyOrchestrationConfig(), revision: 1 }),
					update,
				},
			});
			if (device) link("online");
			useTabsStore.setState({
				activeTabId: tab,
				tabs: [
					{
						id: tab,
						device,
						kind: "agent",
						cwd: "/repo",
						status: "ready",
						unreadDone: false,
						backend: agy.backend,
						accountId: agy.id,
					},
				],
			});
			const runtime = ensureTabRuntime(tab);
			setFocusedSessionRuntime(tab);
			useModelStore.setState({ accountId: agy.id, model: neon, availableThinkingLevels: ["high"] });
			useComposerStore.setState({ draft: "keep" });
			useMessagesStore.getState().appendMessage({ role: "user", content: "history", timestamp: 1 });
			const history = useMessagesStore.getState().messages;
			useUiStore.setState({ modelPickerOpen: true });
			const row = (id: string) => document.querySelector<HTMLButtonElement>(`[data-model-id="${id}"]`)!;
			try {
				await mount(tab);
				await act(async () => document.querySelector<HTMLElement>('[data-tab-id="openai"]')!.click());
				vi.useFakeTimers();
				await act(async () => row(destination.id).click());
				expect(row(destination.id).disabled).toBe(true);
				if (device)
					expect(commandForTab).toHaveBeenCalledWith(
						tab,
						expect.objectContaining({ type: "set_model", accountId: codex.id, modelId: destination.id }),
						expect.any(Number),
					);
				else
					expect(setSelection).toHaveBeenCalledWith({
						tabId: tab,
						accountId: codex.id,
						modelId: destination.id,
						subProvider: null,
					});
				const held = runtime.command({ type: "prompt", message: "keep" }).catch(error => error);
				if (scenario === "late state" || scenario === "slow default save" || scenario === "refresh refused") {
					expect(sends).toEqual([]);
					live = destination;
					await act(async () => {
						receipt.resolve({ ok: true });
						await vi.dynamicImportSettled();
					});
				}
				if (scenario === "slow default save" || scenario === "refresh refused") {
					expect(update).toHaveBeenCalledOnce();
					expect(useUiStore.getState().modelPickerOpen).toBe(false);
					expect(useModelStore.getState().model?.id).toBe(destination.id);
					expect((await held).success).toBe(true);
					expect(sends).toEqual([`${codex.id}/${destination.id}`]);
					return;
				}
				if (scenario === "refused" || scenario === "remote timeout")
					await act(async () => receipt.resolve({ ok: false, error: "switch_failed" }));
				else if (device) {
					await act(async () => link("offline"));
					await act(async () => link("online"));
				} else
					await act(async () => {
						await vi.advanceTimersByTimeAsync(READY_WAIT_CAP_MS);
					});
				expect(useUiStore.getState().modelPickerOpen).toBe(true);
				await act(async () => document.querySelector<HTMLElement>('[data-tab-id="google"]')!.click());
				expect(row(carbon.id).disabled).toBe(false);
				expect(sends).toEqual([]);
				expect(await held).toBeInstanceOf(Error);
				expect(useComposerStore.getState().draft).toBe("keep");
				expect(useMessagesStore.getState().messages).toBe(history);
				if (["late commit", "lost receipt", "late reconciliation", "remote timeout"].includes(scenario)) {
					// The host may have installed the new lane without delivering its answer yet.
					live = destination;
					if (scenario === "late reconciliation") {
						await act(async () => receipt.resolve({ ok: true }));
						expect(commandForTab).toHaveBeenCalledWith(tab, { type: "get_state", brief: true }, undefined);
					}
					const uncertain = await runtime.command({ type: "prompt", message: "keep" }).catch(error => error);
					expect(sends).toEqual([]);
					expect(uncertain).toBeInstanceOf(Error);
					if (scenario === "late commit") {
						await act(async () => receipt.resolve({ ok: true }));
						expect(useModelStore.getState()).toMatchObject({
							accountId: codex.id,
							model: { id: destination.id },
						});
						expect(update).not.toHaveBeenCalled();
						expect(sends).toEqual([]);
						await runtime.command({ type: "prompt", message: "retry" });
						expect(sends).toEqual([`${codex.id}/${destination.id}`]);
						return;
					}
				}
				await act(async () => {
					row(carbon.id).click();
					await vi.dynamicImportSettled();
				});
				expect(useUiStore.getState().modelPickerOpen).toBe(false);
				await act(async () => {
					receipt.resolve({ ok: true });
					stale.resolve({ success: true, data: { accountId: codex.id, model: destination } });
				});
				expect(useAccountsStore.getState().selectionByTab[tab]).toEqual(next);
				expect(useModelStore.getState().model?.id).toBe(carbon.id);
				await runtime.command({ type: "prompt", message: "retry" });
				expect(sends).toEqual([`${agy.id}/${carbon.id}`]);
			} finally {
				receipt.resolve({ ok: false });
				stale.resolve(null);
				await act(async () => save.resolve());
				vi.useRealTimers();
				await unmountPicker();
				setFocusedSessionRuntime(null);
				useRemoteStore.getState().reset();
			}
		});

		function largeCatalog() {
			return {
				...codex,
				cachedModels: Array.from({ length: 1000 }, (_, i) => ({
					id: `gpt-${i}`,
					name: `GPT ${i}`,
					provider: "openai-codex",
				})),
			};
		}

		it("shows a bounded set of options from cache while revalidating, including distant keyboard targets", async () => {
			const account = largeCatalog();
			const list = vi.fn(() => new Promise(() => {}));
			Reflect.set(window, "omp", { accounts: { list } });
			useAccountsStore.getState().applySnapshot({ accounts: [account], revision: 1 });
			useAccountsStore.getState().recordTabSelection("large", { accountId: account.id, modelId: "gpt-750" });
			useUiStore.setState({ modelPickerOpen: true });
			await mount("large");
			expect(list).toHaveBeenCalledWith(true);
			const highlighted = () =>
				document
					.getElementById(fieldProps().input.getAttribute("aria-activedescendant")!)
					?.getAttribute("data-model-id");
			expect(highlighted()).toBe("gpt-750");
			expect(rowNames().length).toBeLessThan(50);
			const current = document.querySelector('[data-model-id="gpt-750"]')!;
			expect(current.getAttribute("aria-setsize")).toBe("1000");
			expect(current.getAttribute("aria-posinset")).toBe("751");
			const listbox = document.querySelector<HTMLElement>('[role="listbox"]')!;
			await act(async () => {
				listbox.scrollTop = 500 * 28;
				listbox.dispatchEvent(new Event("scroll"));
			});
			expect(rowNames()).toContain("GPT 500");
			expect(highlighted()).toBe("gpt-750");
			await key("Home");
			expect(highlighted()).toBe("gpt-0");
			await key("End");
			expect(highlighted()).toBe("gpt-999");
			await typeQuery("gpt-555");
			expect(rowNames()).toEqual(["GPT 555"]);
			expect(highlighted()).toBe("gpt-555");
		});

		it("reuses offscreen labels on reopen and rebuilds them for the next snapshot", async () => {
			const account = largeCatalog();
			const label = vi.fn(() => "Offscreen");
			Object.defineProperty(account.cachedModels[900], "name", { get: label });
			Reflect.set(window, "omp", { accounts: { list: () => new Promise(() => {}) } });
			useAccountsStore.getState().applySnapshot({ accounts: [account], revision: 1 });
			document.documentElement.dataset.gpu = "software";
			try {
				useUiStore.setState({ modelPickerOpen: true });
				await mount("large");
				expect(label).toHaveBeenCalled();
				await act(async () => useUiStore.getState().closeModelPicker());
				expect(document.querySelector("[data-model-option]")).toBeNull();
				label.mockClear();
				await act(async () => useUiStore.getState().openModelPicker());
				expect(rowNames()).toContain("GPT 0");
				expect(label).not.toHaveBeenCalled();
				const replacement = largeCatalog();
				replacement.cachedModels[0].name = "Updated";
				await act(async () => useAccountsStore.getState().applySnapshot({ accounts: [replacement], revision: 2 }));
				expect(rowNames()).toContain("Updated");
			} finally {
				delete document.documentElement.dataset.gpu;
			}
		});

		it("keeps keyboard indices global across provider groups during search", async () => {
			const account = largeCatalog();
			const other = {
				...agy,
				cachedModels: [{ id: "other", name: "GPT Other", provider: "google" }],
			};
			await open([account, other], { accountId: account.id, modelId: "gpt-0" });
			await typeQuery("GPT");
			expect(groupHeaders()).toEqual(["Google", "OpenAI"]);
			await key("End");
			const active = document.getElementById(fieldProps().input.getAttribute("aria-activedescendant")!);
			expect(active?.getAttribute("data-model-id")).toBe("gpt-999");
			expect(active?.getAttribute("data-option-index")).toBe("1000");
		});

		it.runIf(process.env.MOMO_INTERACTION_PERF === "1")(
			"measures cached model picker open",
			async () => {
				const account = largeCatalog();
				const snapshot = { accounts: [account], revision: 1 };
				let refresh: PromiseWithResolvers<typeof snapshot>;
				Reflect.set(window, "omp", { accounts: { list: () => refresh.promise } });
				useAccountsStore.getState().applySnapshot(snapshot);
				const timings = measureFirstCommit();
				await mount("large", () => (
					<Profiler id="picker" onRender={timings.onRender}>
						<CoordinatorModelPicker />
					</Profiler>
				));
				// Drop the exit animation so each opening has to mount the full visible list.
				document.documentElement.dataset.gpu = "software";
				try {
					for (let i = -5; i < 100; i++) {
						refresh = Promise.withResolvers();
						if (i >= 0) timings.start();
						await act(async () => useUiStore.getState().openModelPicker());
						if (i >= 0) timings.stop();
						expect(document.querySelector("[data-model-option]")).not.toBeNull();
						await act(async () => {
							useUiStore.getState().closeModelPicker();
							refresh.resolve(snapshot);
						});
						expect(document.querySelector("[data-model-option]")).toBeNull();
					}
				} finally {
					delete document.documentElement.dataset.gpu;
				}
				timings.report("Cached model picker, 1000 models");
			},
			60_000,
		);

		it("matches the local live CLI family over stale tab state and recovers the catalog ladder", async () => {
			const neon = { ...agy.cachedModels[0], reasoning: true, reasoningEfforts: ["low", "medium", "high", "xhigh"] };
			const before = useModelStore.getState();
			try {
				useModelStore.setState({
					accountId: agy.id,
					model: { ...neon, id: "gemini-4-neon-high", subProvider: "google" },
					nativeBackend: true,
					availableThinkingLevels: [],
				});
				await open([codex, ACCOUNTS[0], { ...agy, cachedModels: [neon] }], {
					accountId: codex.id,
					modelId: codex.cachedModels[0].id,
				});
				expect(tabNames()).toEqual(["Anthropic", "Google", "OpenAI"]);
				expect(document.querySelector('[data-model-id="gemini-4-neon"]')?.getAttribute("aria-selected")).toBe(
					"true",
				);
				expect(
					Array.from(document.querySelectorAll("[data-thinking-option]"), n =>
						n.getAttribute("data-thinking-option"),
					),
				).toEqual(["auto", "low", "medium", "high", "xhigh"]);
			} finally {
				await act(async () => useModelStore.setState(before));
			}
		});
		it("opens on the model in use's provider, lists only its models and switches by click and ←/→", async () => {
			await open([agy, ACCOUNTS[0], ACCOUNTS[1], codex], { accountId: "acct_work", modelId: "claude-opus-4-6" });
			expect(tabNames()).toEqual(["Anthropic", "Google", "OpenAI"]);
			expect(selectedTab()).toBe("anthropic");
			// Two Claude accounts share the tab: one list, no account headers, the one in use's models first.
			expect(rowNames()).toEqual(["Claude Opus 4.6", "Claude Sonnet 4.6"]);
			expect(groupHeaders()).toEqual([]);

			await act(async () => document.body.querySelector<HTMLElement>('[data-tab-id="google"]')?.click());
			expect(selectedTab()).toBe("google");
			expect(rowNames()).toEqual(["Gemini 4 Neon", "Gemini 4 Carbon"]);
			// One account in the tab: no header over its rows.
			expect(groupHeaders()).toEqual([]);

			await key("ArrowRight");
			expect(selectedTab()).toBe("openai");
			expect(rowNames()).toEqual(["GPT-6.2 Sol"]);
			await key("ArrowLeft");
			expect(selectedTab()).toBe("google");
		});

		it("searches every provider whatever tab is chosen, and a tab click clears the search", async () => {
			await open([agy, ACCOUNTS[0], codex], { accountId: "acct_agy", modelId: "gemini-4-neon" });
			expect(selectedTab()).toBe("google");
			await typeQuery("sol");
			expect(rowNames()).toEqual(["GPT-6.2 Sol"]);
			expect(selectedTab()).toBeUndefined();
			await typeQuery("4");
			expect(rowNames()).toEqual(["Claude Sonnet 4.6", "Gemini 4 Neon", "Gemini 4 Carbon"]);
			await act(async () => document.body.querySelector<HTMLElement>('[data-tab-id="openai"]')?.click());
			expect((document.body.querySelector("input") as HTMLInputElement).value).toBe("");
			expect(rowNames()).toEqual(["GPT-6.2 Sol"]);
		});

		it("finds newer Claude Code models by full name alongside older Antigravity models", async () => {
			const older = { id: "claude-opus-5-5", name: "Claude Opus 5.5", provider: "google" };
			const newer = { id: "claude-opus-5-6", name: "Opus 5.6", provider: "anthropic" };
			await open(
				[
					{ ...agy, cachedModels: [older] },
					{ ...ACCOUNTS[0], cachedModels: [newer, { ...older, name: "Opus 5.5", provider: "anthropic" }] },
				],
				{ accountId: agy.id, modelId: older.id },
			);
			await typeQuery("Claude Opus");
			expect(rowNames()).toEqual([newer.name, older.name]);
			await typeQuery("claude opus 5.6");
			expect(rowNames()).toEqual(["Opus 5.6"]);
		});

		it("shows no tab strip, key hint or id line for one provider", async () => {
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
			expect(document.body.querySelector("[data-model-picker-footer]")).toBeNull();
			expect(document.body.querySelector("[data-model-picker-manage-accounts]")).toBeNull();
		});

		describe("Apple's on-device model a profile never connected (#613)", () => {
			const sonnet = { ...ACCOUNTS[0].cachedModels[0], subProvider: "anthropic" };
			// Stock omp lists it with no sign-in on an Apple silicon Mac with Apple Intelligence on.
			const apple = {
				id: "on-device",
				name: "Apple AFM 3 Core Advanced",
				provider: "apple",
				subProvider: "apple",
				contextWindow: 8_192,
			};
			const omp = {
				...ACCOUNTS[0],
				id: "acct_omp",
				kind: "omp",
				backend: { kind: "omp" },
				label: "OMP",
				identity: null,
				storage: { kind: "omp_profile", isolated: true },
				ompProviders: ["anthropic", "google-ai-ultra"],
				cachedModels: [
					sonnet,
					apple,
					{
						id: "gemini-4-hydrogen",
						name: "Gemini 4 Hydrogen",
						provider: "google-ai-ultra",
						subProvider: "google-ai-ultra",
					},
				],
			} as RegisteredAccount;
			const accounts = [omp, ACCOUNTS[0], codex];

			async function expectNoApple() {
				expect(tabNames()).toEqual(["Anthropic", "Google", "OpenAI"]);
				expect(document.body.querySelector('[data-tab-id="apple"]')).toBeNull();
				// The same model over the OMP sign-in and Claude Code stays one row.
				expect(rowNames()).toEqual(["Claude Sonnet 4.6"]);
				for (const query of ["apple", "AFM"]) {
					await typeQuery(query);
					expect(rowNames()).toEqual([]);
				}
				expect(document.body.textContent).not.toContain("Apple AFM 3 Core Advanced");
			}

			it("lists no Apple tab or row on this computer", async () => {
				await open(accounts, { accountId: "acct_personal", modelId: "claude-sonnet-4-6" });
				await expectNoApple();
			});

			it("lists none for a paired computer whose core still sends the row", async () => {
				const tab = "paired-apple";
				const device = "macbook";
				const list = vi.fn(async () => ({ accounts, revision: 1 }));
				Reflect.set(window, "omp", {
					accountTarget: () => ({ accounts: { list } }),
					rpc: { commandForTab: vi.fn(async () => ({ success: true, data: { model: sonnet } })) },
				});
				useRemoteStore.setState({
					state: { hosts: [{ deviceId: device, name: "MacBook", state: "online" }] } as ReturnType<
						typeof useRemoteStore.getState
					>["state"],
				});
				useTabsStore.setState({
					activeTabId: tab,
					tabs: [{ id: tab, device, cwd: "/repo", kind: "agent", status: "ready", unreadDone: false }],
				});
				try {
					useUiStore.setState({ modelPickerOpen: true });
					await mount(tab);
					await act(async () => {});
					expect(list).toHaveBeenCalled();
					await expectNoApple();
				} finally {
					useRemoteStore.getState().reset();
					useTabsStore.getState().reset();
				}
			});
		});

		describe("accounts of one provider", () => {
			const model = (id: string, name: string) => ({ id, name, provider: "anthropic", contextWindow: 200_000 });
			const OPUS = model("claude-opus-5-5", "Opus 5.5");
			const FABLE = model("claude-fable-5-2", "Fable 5.2");
			const SONNET = model("claude-sonnet-5-5", "Sonnet 5.5");
			const HAIKU = model("claude-haiku-5-5", "Haiku 5.5");
			const claude = (
				id: string,
				label: string,
				cachedModels: AccountModelDescriptor[] = [OPUS, FABLE, SONNET, HAIKU],
			) =>
				({
					...ACCOUNTS[0],
					id,
					label,
					identity: { email: `${id}@example.com` },
					cachedModels,
				}) as RegisteredAccount;
			const personal = claude("personal", "Claude Code (개인)");
			const work = claude("work", "Claude Code (회사)", [OPUS, SONNET, FABLE]);
			let setSelection = vi.fn();

			async function openWith(
				accounts: RegisteredAccount[],
				selection: { accountId: string; modelId: string; subProvider?: string } = {
					accountId: "personal",
					modelId: OPUS.id,
				},
				answer: { ok: boolean; error?: string } = { ok: true },
			) {
				setSelection = vi.fn(async () => answer);
				Reflect.set(window, "omp", {
					accounts: { list: vi.fn(async () => ({ accounts, revision: 1 })) },
					orchestration: {
						get: vi.fn(async () => ({ config: emptyOrchestrationConfig(), revision: 1 })),
						update: vi.fn(async ({ config }: { config: object }) => ({ ok: true, config, revision: 2 })),
					},
					tabs: { setSelection },
				});
				useTabsStore.setState({ activeTabId: "tab-accounts" });
				useAccountsStore
					.getState()
					.recordTabSelection("tab-accounts", { ...selection, subProvider: selection.subProvider ?? null });
				useUiStore.setState({ modelPickerOpen: true });
				await mount();
				await act(async () => {});
			}
			const clickRow = (name: string) =>
				act(async () => {
					const row = [...document.body.querySelectorAll<HTMLElement>("[data-model-option]")].find(
						item => item.querySelector(".truncate")?.textContent === name,
					);
					row?.click();
					await vi.dynamicImportSettled();
				});
			const picked = () => setSelection.mock.calls.map(([call]) => [call.accountId, call.modelId]);
			/** A usage row: `windows` as `[kind, used | undefined, status]`. */
			const usageRow = (
				accountId: string,
				windows: Array<[string, number | undefined, string?]>,
				extra: Record<string, unknown> = {},
			) => ({
				accountId,
				state: { state: "ok" },
				// The book's `peak` counts every window, a model's own cap too (`usage/book.rs`).
				peak: windows.some(([, used]) => used !== undefined)
					? Math.max(...windows.flatMap(([, used]) => (used === undefined ? [] : [used])))
					: undefined,
				windows: windows.map(([kind, used, status]) => ({
					id: kind,
					kind,
					label: kind === "model" ? "Fable" : "",
					used,
					status: status ?? ((used ?? 0) >= 1 ? "exhausted" : "ok"),
				})),
				...extra,
			});
			const usage = (entries: object[], device?: string) =>
				useUsageOverviewStore.setState({ device, overview: { entries } as never });

			it("lists one Google row and picks the available OMP sign-in even while filtering for another route", async () => {
				const neon = agy.cachedModels[0];
				const api = { ...ACCOUNTS[2], enabled: true, cachedModels: [neon] };
				const omp: RegisteredAccount = {
					...personal,
					id: "omp",
					kind: "omp",
					backend: { kind: "omp" },
					storage: { kind: "omp_profile", isolated: true },
					cachedModels: [
						{ ...neon, subProvider: "google-ai-ultra" },
						{ ...neon, subProvider: "google" },
					],
				};
				await openWith([codex, api, omp, personal, { ...agy, cachedModels: [neon, SONNET] }], {
					accountId: agy.id,
					modelId: neon.id,
				});
				expect(tabNames()).toEqual(["Anthropic", "Google", "OpenAI"]);
				expect(selectedTab()).toBe("google");
				expect(rowNames()).toEqual([neon.name, SONNET.name]);
				const labels = () => [...document.querySelectorAll("[data-model-route]")].map(el => el.textContent);
				expect(labels()).toEqual(["Antigravity+3", "Antigravity+1"]);
				expect(
					document.querySelector("[data-model-option][aria-selected=true]")?.getAttribute("data-model-account-id"),
				).toBe(agy.id);
				await typeQuery("Sonnet");
				expect(rowNames()).toEqual([SONNET.name]);
				await typeQuery("Antigravity");
				expect(rowNames()).toEqual([neon.name, SONNET.name]);
				await typeQuery("Gemini API");
				expect(rowNames()).toEqual([neon.name]);
				await act(async () =>
					usage([
						usageRow(agy.id, [["weekly", 1]]),
						usageRow(api.id, [["weekly", 0.1]], { cooldownUntilMs: Date.now() + 60_000 }),
						usageRow(omp.id, [["weekly", 1]], { provider: "google-ai-ultra" }),
						usageRow(omp.id, [["weekly", 0.4]], { provider: "google" }),
					]),
				);
				expect(labels()).toEqual(["Gemini · OMP+3"]);
				await clickRow(neon.name);
				expect(setSelection).toHaveBeenCalledWith({
					tabId: "tab-accounts",
					accountId: omp.id,
					modelId: neon.id,
					subProvider: "google",
				});
			});

			it("keeps the same concrete model checked when a refresh only lists it on another account", async () => {
				const selection = { accountId: personal.id, modelId: SONNET.id };
				await openWith([personal], selection);
				const checked = () =>
					document.querySelector('[data-model-id][aria-selected="true"]')?.getAttribute("data-model-id");
				expect(checked()).toBe(SONNET.id);
				const refreshed = { ...personal, modelsSource: "live" as const, cachedModels: [FABLE] };
				await act(async () =>
					useAccountsStore.getState().applySnapshot({ accounts: [work, refreshed], revision: 2 }),
				);
				expect(checked()).toBe(SONNET.id);
				const retired = translate("modelPicker.retired", { model: SONNET.id });
				expect(document.body.textContent).not.toContain(retired);
				expect(useAccountsStore.getState().selectionByTab["tab-accounts"]).toMatchObject(selection);
				expect(picked()).toEqual([]);
				await act(async () =>
					useAccountsStore.getState().applySnapshot({
						accounts: [{ ...work, customBaseUrl: "https://separate.example.test" }, refreshed],
						revision: 3,
					}),
				);
				expect(checked()).toBeUndefined();
				expect(document.body.textContent).toContain(retired);
			});

			it("lists each model once, with no account headers and no manual account selector bar", async () => {
				await openWith([personal, work]);
				expect(rowNames()).toEqual(["Opus 5.5", "Fable 5.2", "Sonnet 5.5", "Haiku 5.5"]);
				expect(groupHeaders()).toEqual([]);
				expect(document.body.querySelectorAll("[data-account-model-group]").length).toBe(0);
				expect(document.body.querySelector("[data-model-picker-account]")).toBeNull();
				expect(document.body.querySelector("[data-model-account-choice]")).toBeNull();
				expect(document.body.querySelector("[data-model-account-select]")).toBeNull();
			});

			it("Auto keeps the account in use while it has room, else takes the one with the most left", async () => {
				await openWith([personal, work]);
				await clickRow("Sonnet 5.5");
				expect(picked()).toEqual([["personal", SONNET.id]]);
				await unmountPicker();
				usage([usageRow("personal", [["five_hour", 1]]), usageRow("work", [["five_hour", 0.3]])]);
				await openWith([personal, work]);
				await clickRow("Sonnet 5.5");
				expect(picked()).toEqual([["work", SONNET.id]]);
			});

			it("Auto reads the account-wide windows: one model's spent cap keeps the account for another model", async () => {
				// 개인's Fable cap is used up, its session at 10%: Sonnet still runs on 개인.
				usage([
					usageRow("personal", [
						["five_hour", 0.1],
						["model", 1],
					]),
					usageRow("work", [["five_hour", 0.3]]),
				]);
				await openWith([personal, work]);
				await clickRow("Sonnet 5.5");
				expect(picked()).toEqual([["personal", SONNET.id]]);
			});

			it("Auto counts a window exhausted by status alone, with no share reported", async () => {
				usage([usageRow("personal", [["weekly", undefined, "exhausted"]]), usageRow("work", [["five_hour", 0.5]])]);
				await openWith([personal, work]);
				await clickRow("Sonnet 5.5");
				expect(picked()).toEqual([["work", SONNET.id]]);
			});

			it("Auto on an OMP sub-provider tab reads that sub-provider's sign-in, not another's", async () => {
				const sonnet = { id: "claude-sonnet-5-5", name: "Sonnet 5.5", provider: "omp", subProvider: "anthropic" };
				const ompProfile = (id: string, label: string) =>
					({
						...ACCOUNTS[0],
						id,
						label,
						kind: "omp",
						backend: { kind: "omp" },
						storage: { kind: "omp_profile", isolated: true },
						cachedModels: [sonnet, { id: "gpt-6.2", name: "GPT-6.2", provider: "omp", subProvider: "openai" }],
					}) as RegisteredAccount;
				// Profile A: OpenAI at 10% (its active sign-in), Anthropic used up. Profile B: Anthropic at 20%.
				usage([
					usageRow("omp_a", [["five_hour", 0.1]], { provider: "openai", active: true }),
					usageRow("omp_a", [["five_hour", 1]], { provider: "anthropic" }),
					usageRow("omp_b", [["five_hour", 0.2]], { provider: "anthropic", active: true }),
				]);
				await openWith([ompProfile("omp_a", "OMP A"), ompProfile("omp_b", "OMP B")], {
					accountId: "omp_a",
					modelId: sonnet.id,
					subProvider: "anthropic",
				});
				expect(
					document.body
						.querySelector("[data-model-provider-tabs] [aria-selected=true]")
						?.getAttribute("data-tab-id"),
				).toBe("anthropic");
				await clickRow("Sonnet 5.5");
				expect(setSelection.mock.calls.map(([call]) => [call.accountId, call.subProvider])).toEqual([
					["omp_b", "anthropic"],
				]);
			});

			it("Auto never moves a chat to another endpoint: each endpoint is its own tab, picked explicitly", async () => {
				const compatible = (id: string, url: string, status: RegisteredAccount["status"]) =>
					({
						...ACCOUNTS[0],
						id,
						label: id,
						kind: "direct_api",
						backend: { kind: "direct_api", provider: "open_ai_compatible" },
						storage: { kind: "encrypted_secret" },
						customBaseUrl: url,
						status,
						cachedModels: [{ id: "shared-model", name: "Shared Model", provider: "open_ai_compatible" }],
					}) as RegisteredAccount;
				const a = compatible("api_a", "https://a.example.com/v1", { state: "needs_auth" });
				const b = compatible("api_b", "https://b.example.com/v1/", { state: "ready" });
				await openWith([a, b], { accountId: "api_a", modelId: "shared-model" });
				const tabs = [...document.body.querySelectorAll("[data-model-provider-tabs] [role=tab]")];
				expect(tabs.map(tab => tab.querySelector(".truncate")?.textContent)).toEqual([
					"OpenAI-Compatible API · a.example.com",
					"OpenAI-Compatible API · b.example.com",
				]);
				expect(document.body.querySelector("[data-model-picker-account]")).toBeNull();
				await clickRow("Shared Model");
				// A needs signing in again, yet the pick stays on A's server: nothing moves it to B unasked.
				expect(picked()).toEqual([["api_a", "shared-model"]]);
				// Reaching B's server is an explicit pick of B's tab.
				await act(async () => useUiStore.setState({ modelPickerOpen: true }));
				await act(async () =>
					document.body
						.querySelector<HTMLElement>('[data-tab-id="direct_api:open_ai_compatible@https://b.example.com/v1"]')
						?.click(),
				);
				await clickRow("Shared Model");
				expect(picked().at(-1)).toEqual(["api_b", "shared-model"]);
			});

			const compatibleAt = (id: string, url: string, models: string[]) =>
				({
					...ACCOUNTS[0],
					id,
					label: id,
					kind: "direct_api",
					backend: { kind: "direct_api", provider: "open_ai_compatible" },
					storage: { kind: "encrypted_secret" },
					customBaseUrl: url,
					status: { state: "ready" },
					modelsSource: "live",
					cachedModels: models.map(model => ({ id: model, name: model, provider: "open_ai_compatible" })),
				}) as RegisteredAccount;

			it("a chat whose model left its server's catalog opens on that server's tab and picks the replacement there", async () => {
				const a = compatibleAt("api_a", "https://a.example.com/v1", ["shared-model"]);
				const b = compatibleAt("api_b", "https://b.example.com/v1", ["shared-model"]);
				await openWith([a, b], { accountId: "api_b", modelId: "b-only-model" });
				expect(
					document.body
						.querySelector("[data-model-provider-tabs] [role=tab][aria-selected=true]")
						?.getAttribute("data-tab-id"),
				).toBe("direct_api:open_ai_compatible@https://b.example.com/v1");
				await clickRow("shared-model");
				expect(picked()).toEqual([["api_b", "shared-model"]]);
			});

			it("two endpoints on one host read apart by their path", async () => {
				const a = compatibleAt("api_a", "https://gateway.example/team/a", ["shared-model"]);
				const b = compatibleAt("api_b", "https://gateway.example/team/b/", ["shared-model"]);
				const c = compatibleAt("api_c", "https://other.example/v1", ["shared-model"]);
				await openWith([a, b, c], { accountId: "api_a", modelId: "shared-model" });
				const tabs = [...document.body.querySelectorAll("[data-model-provider-tabs] [role=tab]")];
				const names = [
					"OpenAI-Compatible API · gateway.example/team/a",
					"OpenAI-Compatible API · gateway.example/team/b",
					"OpenAI-Compatible API · other.example",
				];
				expect(tabs.map(tab => tab.querySelector(".truncate")?.textContent)).toEqual(names);
				expect(tabs.map(tab => tab.textContent)).toEqual(names);
			});

			it("a search lists each matching model once per provider", async () => {
				await openWith([personal, work, codex]);
				await typeQuery("5.5");
				expect(rowNames()).toEqual(["Opus 5.5", "Sonnet 5.5", "Haiku 5.5"]);
				expect(groupHeaders()).toEqual([]);
				await typeQuery("2");
				// Claude's match once, then Codex's, each under its provider.
				expect(rowNames()).toEqual(["Fable 5.2", "GPT-6.2 Sol"]);
				expect(groupHeaders()).toEqual(["Anthropic", "OpenAI"]);
			});

			it("shows no manual account selector even with four or more accounts", async () => {
				await openWith([personal, work, claude("lab", "Claude Code (연구)"), claude("team", "Claude Code (팀)")]);
				expect(document.body.querySelector("[data-model-picker-account]")).toBeNull();
				expect(document.body.querySelector("[data-model-account-select]")).toBeNull();
				expect(document.body.querySelector("[data-model-account-choice]")).toBeNull();
			});

			it("keeps the concrete bound model when a legacy host reports a live default selector", async () => {
				useModelStore.setState({ accountId: personal.id, model: { provider: "anthropic", id: "@default" } });
				try {
					await openWith([personal], { accountId: personal.id, modelId: SONNET.id });
					const selected = document.querySelector('[data-model-option][aria-selected="true"]');
					expect(selected?.getAttribute("data-model-id")).toBe(SONNET.id);
					expect(document.body.textContent).not.toContain("@default");
				} finally {
					await act(async () => useModelStore.getState().reset());
				}
			});

			it("a chat saved on Claude Code's `default` finds the model it was folded into, not listed first", async () => {
				const aliased = claude("personal", "Claude Code (개인)", [
					SONNET,
					{ ...model("claude-opus-5-5", "Opus 5.5"), aliases: ["opus", "default"] },
				]);
				Object.assign(aliased, { modelsSource: "live" });
				await openWith([aliased], { accountId: "personal", modelId: "default" });
				const rows = [...document.body.querySelectorAll("[data-model-option]")];
				expect(rows.map(row => row.getAttribute("aria-selected"))).toEqual(["false", "true"]);
				expect(document.body.textContent).not.toContain(translate("modelPicker.retired", { model: "default" }));
				expect(
					document.body.querySelector("[aria-activedescendant]")?.getAttribute("aria-activedescendant"),
				).toMatch(/-option-1$/);
			});

			it("clicking the provider tab already in view keeps the highlight", async () => {
				await open([agy, personal, work], { accountId: "personal", modelId: OPUS.id });
				const active = () =>
					document.body.querySelector("[aria-activedescendant]")?.getAttribute("aria-activedescendant");
				await key("ArrowDown");
				await key("ArrowDown");
				expect(active()).toMatch(/-option-2$/);
				await act(async () => document.body.querySelector<HTMLElement>('[data-tab-id="anthropic"]')?.click());
				expect(active()).toMatch(/-option-2$/);
			});
		});
	});

	it("removes stale Coordinator references from orchestration and model picker copy (P2-7)", () => {
		expect(accountsOrchestrationKo["orchestration.role.inheritCoordinator"]).not.toContain("조율 모델");
		expect(accountsOrchestrationKo).not.toHaveProperty(["orchestration.role.worker.desc"]);
		expect(accountsOrchestrationKo).not.toHaveProperty(["orchestration.role.review.desc"]);
		expect(accountsOrchestrationEn["orchestration.role.inheritCoordinator"]).not.toContain("Coordinator");
		expect(accountsOrchestrationEn["modelPicker.coordinatorTitle"]).toBe("Model");
		expect(accountsOrchestrationKo["modelPicker.coordinatorTitle"]).toBe("모델");
	});
});
