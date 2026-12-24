import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { CODEX_PROBE_TIMEOUT, codexPickerSequence, hasCodexProbe } from "../../../../scripts/tooling/test-codex-picker";
import type { AvailableModelsResult, ModelInfo, ModelReleaseDatesResult } from "../../../shared/rpc-types";
import { REMOTE_STATE } from "../../dev-harness/fixture-settings";
import { PHONE_QUERY } from "../../hooks/shell-queries";
import { resetShellModeForTests } from "../../hooks/use-shell-mode";
import { formatClock } from "../../lib/format";
import { I18nProvider, translate } from "../../lib/i18n";
import { useModelStore } from "../../stores/model";
import { useRemoteStore } from "../../stores/remote";
import { useSessionStore } from "../../stores/session";
import { READY_WAIT_CAP_MS } from "../../stores/tab-ready-gate";
import { useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
	requestAnimationFrame: (callback: () => void) => setTimeout(callback, 0),
});
const elementPrototype = HTMLElement.prototype as unknown as Record<string, unknown>;
if (typeof elementPrototype.scrollIntoView !== "function") elementPrototype.scrollIntoView = () => {};

const ok = (data: unknown) => ({ type: "response", command: "x", success: true, data });
let recent: unknown = { selectors: ["openai/gpt-5", "gone/model", "anthropic/claude"] };
const setModel = vi.fn(async (provider: string, id: string) => ok({ provider, id }));
const command = vi.fn(async (request?: { type: string }) =>
	ok(
		request?.type === "get_state"
			? { sessionId: "s", isStreaming: false, isCompacting: false, messageCount: 0, todoPhases: [] }
			: {},
	),
);
const setModelRole = vi.fn(async () => ok({}));
const setThinkingLevel = vi.fn(async (level: string) => ok({ thinkingLevel: level, thinkingConfigured: level }));
const getModelReleaseDates = vi.fn(async () => ok({ dates: { old: 100, "new-a": 200, "new-b": 200 } }));
Reflect.set(window, "omp", {
	rpc: {
		getRecentModels: vi.fn(async () => ok(recent)),
		getModelReleaseDates,
		getSettings: vi.fn(async () => ok({ values: {} })),
		command,
		setModel,
		setModelRole,
		setThinkingLevel,
	},
	events: { onConfigUpdate: vi.fn(() => () => {}) },
});

// Loaded after the linkedom globals exist: react-dom reads `window`/`document` at import.
const { createRoot } = await import("react-dom/client");
const { ModelPicker } = await import("./ModelPicker");

const MODELS = [
	{ provider: "anthropic", id: "claude", name: "Claude", description: "Careful writer" },
	{ provider: "openai", id: "gpt-5", name: "GPT-5" },
	{ provider: "openai", id: "gpt-mini", name: "GPT mini" },
] as ModelInfo[];

let container: HTMLElement;
let root: Root;

function connectedRows(models: ModelInfo[]) {
	return [...new Set(models.map(model => model.provider))].map(id => ({
		id,
		name: id,
		authenticated: true,
		disabled: false,
		loginAvailable: false,
		modelCount: models.filter(m => m.provider === id).length,
	}));
}

async function mount(models: ModelInfo[] = MODELS, catalogRead?: Promise<AvailableModelsResult>): Promise<void> {
	if (!useTabsStore.getState().activeTabId)
		useTabsStore.setState({
			activeTabId: "stock",
			tabs: [
				{
					id: "stock",
					cwd: "/project",
					kind: "agent",
					status: "ready",
					unreadDone: false,
					backend: { kind: "omp" },
				},
			],
		});
	useSessionStore.setState({ status: "ready" });
	const existing = useModelStore.getState().providers;
	const providers = existing.length ? existing : connectedRows(models);
	useModelStore.setState({
		availableModels: models,
		providers,
		refreshProviders: vi.fn(async () => ({
			...((await catalogRead) ?? { models, discoveryStates: [], refreshPending: false, generation: 1 }),
			providers,
		})),
	});
	useUiStore.setState({ modelPickerOpen: true });
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root.render(
			<I18nProvider>
				<ModelPicker />
			</I18nProvider>,
		);
	});
	await act(async () => {});
}

function groupNames(): string[] {
	return Array.from(document.querySelectorAll("[data-model-group]")).map(group =>
		String(group.getAttribute("aria-label")),
	);
}

async function switchProvider(id: string) {
	const tab = document.querySelector(`[role="tab"][data-tab-id="${id}"]`);
	if (!(tab instanceof HTMLElement)) throw new Error(`Missing provider tab ${id}`);
	await act(async () => tab.click());
}

function rows(groupId: string): string[] {
	return Array.from(document.querySelectorAll(`[data-model-group="${groupId}"] [role="option"]`)).map(option =>
		String(option.textContent),
	);
}

afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
	recent = { selectors: ["openai/gpt-5", "gone/model", "anthropic/claude"] };
	setModel.mockClear();
	command.mockClear();
	setModelRole.mockClear();
	getModelReleaseDates.mockReset();
	getModelReleaseDates.mockResolvedValue(ok({ dates: { old: 100, "new-a": 200, "new-b": 200 } }));
	useModelStore.getState().reset();
	useRemoteStore.getState().reset();
	useSessionStore.getState().reset();
	useTabsStore.getState().reset();
	useUiStore.setState({ modelPickerOpen: false });
});

it("offers real stock models even when a legacy catalog contains default placeholders", async () => {
	recent = { selectors: ["openai/@default", "openai/default"] };
	await mount([
		{ provider: "openai", id: "@default", name: "기본값" },
		{ provider: "openai", id: "default", name: "Default Model" },
		{ provider: "openai", id: "gpt-5", name: "Default (recommended)" },
	]);
	const rows = [...document.querySelectorAll('[role="option"]')];
	expect(rows).toHaveLength(1);
	expect(rows[0]?.textContent).toContain("gpt-5");
	expect(rows[0]?.textContent).not.toMatch(/default|기본값/i);
});

it("orders stock tabs by the displayed provider name regardless of catalog order", async () => {
	useModelStore.setState({
		providers: connectedRows([
			{ provider: "z", id: "z" },
			{ provider: "a", id: "a" },
		]).map(p => ({ ...p, name: p.id === "z" ? "alpha" : "Zeta" })),
	});
	await mount();
	expect(
		Array.from(document.querySelectorAll('[role="tab"][data-tab-id]'), tab => tab.getAttribute("data-tab-id")),
	).toEqual(["z", "a"]);
});

it("groups stock services under their company and keeps the current route on the single shared row", async () => {
	const models = ["google", "openai-codex", "google-antigravity", "anthropic", "google-gemini-cli", "openai"].map(
		provider => ({ provider, id: "same", name: "Shared" }),
	);
	useModelStore.setState({ model: models[2] });
	await mount(models);
	expect(Array.from(document.querySelectorAll("[role=tab]"), tab => tab.textContent)).toEqual([
		"Anthropic",
		"Google",
		"OpenAI",
	]);
	expect(Array.from(document.querySelectorAll("[data-model-route]"), el => el.textContent)).toEqual(["Antigravity"]);
	const row = document.querySelector<HTMLElement>('[data-model-group="google-antigravity"] [role="option"]');
	expect(row).toBeTruthy();
	await act(async () => row?.click());
	expect(setModel).toHaveBeenLastCalledWith("google-antigravity", "same");
});

it("reads and refreshes the paired Antigravity account catalog and switches on its tab", async () => {
	const device = "opaque-desktop";
	const row = {
		id: "remote-agy",
		enabled: true,
		kind: "provider_cli",
		label: "Desktop CLI",
		backend: { kind: "provider_cli", provider: "antigravity" },
		storage: { kind: "managed_cli_home" },
		status: { state: "ready" },
		cachedModels: [{ id: "neon-high", name: "Gemini 4 Neon (High)", provider: "google" }],
	};
	const list = vi.fn(async () => ({ accounts: [row], revision: 1 }));
	const verify = vi.fn(async () => ({ ok: true }));
	const localList = vi.fn();
	const target = vi.fn(() => ({ accounts: { list, verify } }));
	Reflect.set(window.omp, "accountTarget", target);
	Reflect.set(window.omp, "accounts", { list: localList });
	try {
		useRemoteStore
			.getState()
			.apply({ ...REMOTE_STATE, hosts: [{ deviceId: device, name: "데스크탑", state: "online" }] });
		useTabsStore.setState({
			activeTabId: "remote",
			tabs: [
				{
					id: "remote",
					cwd: "/project",
					kind: "agent",
					status: "ready",
					unreadDone: false,
					device,
					backend: { kind: "provider_cli", provider: "antigravity" },
				},
			],
		});
		await mount();
		await act(async () => {
			await vi.dynamicImportSettled();
		});
		expect(useModelStore.getState().refreshProviders).not.toHaveBeenCalled();
		expect(target).toHaveBeenCalledWith(device);
		expect(list).toHaveBeenCalledWith(true);
		expect(document.body.textContent).toContain("데스크탑");
		expect(document.body.textContent).toContain("Gemini 4 Neon (High)");
		await act(async () => document.querySelector<HTMLElement>("[data-model-refresh]")?.click());
		expect(verify).toHaveBeenCalledWith({ id: row.id, modelsOnly: true });
		await act(async () => document.querySelector<HTMLElement>("[data-model-option]")?.click());
		expect(command).toHaveBeenCalledWith(
			expect.objectContaining({ type: "set_model", accountId: row.id, modelId: "neon-high" }),
		);
		expect(localList).not.toHaveBeenCalled();
		await act(async () => useUiStore.getState().openModelPicker());
		expect(document.querySelector("[data-model-picker-manage-accounts]")).toBeNull();
	} finally {
		Reflect.deleteProperty(window.omp, "accountTarget");
		Reflect.deleteProperty(window.omp, "accounts");
	}
});

it("names the paired computer in the picker", async () => {
	const device = "opaque-device-id";
	useRemoteStore
		.getState()
		.apply({ ...REMOTE_STATE, hosts: [{ deviceId: device, name: "Build studio", state: "online" }] });
	useTabsStore.setState({
		activeTabId: "remote",
		tabs: [{ id: "remote", cwd: "/project", status: "ready", kind: "agent", unreadDone: false, device }],
	});
	await mount();
	const dialog = document.querySelector("[role=dialog]");
	expect(dialog?.textContent).toContain("Build studio");
	expect(dialog?.textContent).not.toContain(device);
	expect(dialog?.textContent).toContain(translate("accounts.remote.update", { name: "Build studio" }));
});

describe("ModelPicker while a fallback answers", () => {
	it("checks the person's model, never the stand-in that answers", async () => {
		useModelStore.setState({ model: MODELS[1], chosenModel: MODELS[0] });
		await mount();
		const checked = Array.from(document.querySelectorAll('[data-model-group] [role="option"]'))
			.filter(option => option.querySelector(`[aria-label="${translate("modelPicker.current")}"]`))
			.map(option => String(option.textContent));
		expect(checked.length).toBeGreaterThan(0);
		expect(checked.every(text => text.includes("Claude") && !text.includes("GPT-5"))).toBe(true);
	});
});

describe("ModelPicker Recent group", () => {
	it("puts stock's recently used models on top, skipping ones no longer available", async () => {
		await mount();
		expect(groupNames()[0]).toBe("Recent");
		expect(rows("recent")).toEqual([expect.stringContaining("Claude")]);
		await switchProvider("openai");
		expect(rows("recent")).toEqual([expect.stringContaining("GPT-5")]);
		expect(rows("openai")).toEqual(["GPT mini"]);

		const options = Array.from(document.querySelectorAll('[data-model-group="recent"] [role="option"]'));
		await act(async () => (options[0] as unknown as { click(): void }).click());
		expect(setModel).toHaveBeenCalledWith("openai", "gpt-5");
	});

	it("shows no Recent group without a usage history", async () => {
		recent = { selectors: [] };
		await mount();
		expect(groupNames()).not.toContain("Recent");
	});
});

describe("ModelPicker account availability", () => {
	// Stock's discovery runs in a Bun process of its own: once, here, not inside a test's own timeout.
	beforeAll(() => void (hasCodexProbe && codexPickerSequence()), CODEX_PROBE_TIMEOUT);

	it("withholds a failed key even from Recent, then restores its verified models after recovery", async () => {
		const provider = "anthropic-api-key-2";
		const fetchedAt = 1_800_000_000_000;
		const state = { provider, fetchedAt, optional: false, stale: false, models: [] };
		const other = "anthropic-api-key";
		const failures = [
			{
				...state,
				stale: true,
				lastConfirmedAt: fetchedAt - 300_000,
				models: ["last-confirmed-id"],
				status: "unavailable" as const,
			},
			{ ...state, provider: other, status: "unavailable" as const },
		];
		useModelStore.setState({ discoveryStates: failures });
		recent = { selectors: [`${provider}/opus`, `${other}/opus`] };
		await mount(
			[provider, other].map(provider => ({
				provider,
				id: "opus",
				name: "Opus",
				pickerAvailability: "account-verified",
			})),
		);
		expect(document.body.textContent).toContain(
			translate("providers.keyModelQueryFailed", { time: formatClock(fetchedAt) }),
		);
		expect(document.querySelector(`[data-key-query-failed="${provider}"] li`)?.textContent).toBe("last-confirmed-id");
		expect(document.querySelector(`[data-key-query-failed="${other}"] li`)).toBeNull();
		expect(document.querySelector('[role="option"]')).toBeNull();
		expect(document.body.textContent).not.toContain(translate("modelPicker.connectProvider"));
		const retry = (id: string) => document.querySelector<HTMLElement>(`[data-key-query-failed="${id}"] button`);
		const original = useModelStore.getState().refreshProviders;
		const refresh = vi.fn<typeof original>(async (force, key) => {
			if (key === provider)
				useModelStore.setState({ discoveryStates: [{ ...state, status: "ok", models: ["opus"] }, failures[1]] });
			return original(force, key);
		});
		await act(async () => useModelStore.setState({ refreshProviders: refresh }));
		expect(retry(other)).not.toBeNull();
		await act(async () => retry(provider)?.click());
		expect(refresh).toHaveBeenCalledWith(false, provider);
		expect(rows("recent")).toEqual(["OpusAPI key 2"]);
		expect(rows(provider)).toEqual([]);
		expect(retry(provider)).toBeNull();
		expect(retry(other)).not.toBeNull();
		const recovered = document.querySelector<HTMLElement>('[data-model-group="recent"] [role="option"]');
		expect(recovered).toBeTruthy();
		await act(async () => recovered?.click());
		expect(setModel).toHaveBeenCalledWith(provider, "opus");
	});

	const notice = "We haven’t confirmed which models this account can use yet.";
	const supported = {
		provider: "openai-codex",
		id: "supported",
		name: "Supported",
		pickerAvailability: "account-verified",
	} as const;
	const withheld = {
		provider: "openai-codex",
		id: "shared",
		name: "Withheld",
		pickerAvailability: "account-unverified",
	} as const;
	const api = { provider: "openai", id: "shared", name: "API route" };

	it.skipIf(!hasCodexProbe)("shows only this account's stock catalog across a switch and temporary 429s", async () => {
		const states = codexPickerSequence();
		const alternate = { provider: "openai", id: "fixture-private", name: "API route" };
		recent = { selectors: ["openai-codex/fixture-private", "openai/fixture-private"] };
		await mount([...states.a, alternate]);
		await switchProvider("openai");
		expect(rows("recent")).toEqual([expect.stringContaining("fixture-private")]);
		const show = async (models: ModelInfo[]) =>
			act(async () => useModelStore.setState({ availableModels: [...models, alternate] }));
		await show(states.firstFailure);
		expect(rows("openai-codex")).toEqual([]);
		await switchProvider("openai");
		expect(rows("recent")).toEqual(["API route"]);
		expect(document.body.textContent).toContain(notice);
		await show(states.mixed);
		await switchProvider("openai");
		expect(rows("recent")).toEqual([expect.stringContaining("fixture-private")]);
		for (const models of [states.b, states.limited]) {
			await show(models);
			expect(rows("openai-codex")).toEqual([expect.stringContaining("fixture-common")]);
			expect(rows("recent")).toEqual(["API route"]);
			expect(document.body.textContent).not.toContain(notice);
		}
		expect(states.extraReads).toBe(0);
	});

	it.skipIf(!hasCodexProbe)("withholds the previous mixed route while checking an OAuth-only account", async () => {
		const { mixed, firstFailure } = codexPickerSequence();
		const next = Promise.withResolvers<AvailableModelsResult>();
		recent = { selectors: ["openai-codex/fixture-private"] };
		await mount(mixed, next.promise);
		expect(rows("recent")).toEqual([]);
		await act(async () => {
			useModelStore.setState({ availableModels: firstFailure });
			next.resolve({ models: firstFailure, generation: 1, discoveryStates: [], refreshPending: false });
		});
		expect(rows("openai-codex")).toEqual([]);
		expect(document.body.textContent).toContain(notice);
	});

	it("does not offer the previous in-memory account row while the opening catalog read is pending", async () => {
		const read = Promise.withResolvers<AvailableModelsResult>();
		recent = { selectors: ["openai-codex/supported", "openai/shared"] };
		await mount([supported, api], read.promise);
		await switchProvider("openai");
		expect(rows("recent")).toEqual(["API route"]);
		expect(rows("openai-codex")).toEqual([]);
		await act(async () =>
			read.resolve({ models: [supported, api], generation: 1, discoveryStates: [], refreshPending: false }),
		);
		await switchProvider("openai");
		expect(rows("recent")).toEqual(["SupportedCodex", "API route"]);
	});

	it("keeps supported and API routes, excludes unconfirmed Recent rows, and restores a verified row after retry", async () => {
		recent = { selectors: ["openai-codex/shared", "openai/shared"] };
		await mount([supported, withheld, api]);
		await switchProvider("openai");
		expect(rows("openai-codex")).toEqual(["SupportedCodex"]);

		expect(rows("recent")).toEqual(["API route"]);
		expect(rows("openai")).toEqual([]);
		expect(document.body.textContent).toContain(notice);
		const refresh = vi.fn(useModelStore.getState().refreshProviders);
		await act(async () => useModelStore.setState({ refreshProviders: refresh }));
		const retry = Array.from(document.querySelectorAll("button")).find(
			button => button.textContent === translate("common.retry"),
		);
		expect(retry).toBeDefined();
		await act(async () => retry?.click());
		expect(refresh).toHaveBeenCalledWith(true);
		await act(async () =>
			useModelStore.setState({
				availableModels: [supported, { ...withheld, pickerAvailability: "account-verified" }, api],
			}),
		);
		await switchProvider("openai");
		expect(rows("recent")).toEqual(["WithheldCodex"]);
		expect(document.body.textContent).not.toContain(notice);
	});

	it("does not suggest connecting another provider when all rows await confirmation", async () => {
		await mount([withheld]);
		expect(document.querySelector('[role="option"]')).toBeNull();
		expect(document.body.textContent).toContain(notice);
		expect(document.body.textContent).not.toContain(translate("modelPicker.connectProvider"));
	});
});

describe("ModelPicker pick", () => {
	it("does not treat a subscription as a second API key for auto selection", async () => {
		await mount(
			["anthropic", "anthropic-api-key"].map(provider => ({
				provider,
				id: "shared",
				pickerAvailability: "account-verified",
			})),
		);
		expect(rows("claude-api-auto")).toEqual([]);
		expect(rows("anthropic-api-key")).toHaveLength(0);
		expect(rows("anthropic")).toHaveLength(1);
	});
	it("offers a single automatic row for shared keys and retains the single-key models", async () => {
		const a = "anthropic-api-key";
		const b = `${a}-2`;
		await mount([
			{ provider: a, id: "shared", pickerAvailability: "account-verified" },
			{ provider: b, id: "shared", pickerAvailability: "account-verified" },
			{ provider: b, id: "private", pickerAvailability: "account-verified" },
			{ provider: a, id: "private", pickerAvailability: "account-unverified" },
		]);
		expect(groupNames()[0]).toBe("Claude API (auto)");
		expect(rows("claude-api-auto")).toEqual(["shared"]);
		expect(rows(b)).toEqual(["private"]);
		expect(rows(a)).toEqual([]);
		const first = document.querySelector('[role="option"]');
		if (!(first instanceof HTMLElement)) throw new Error("Missing auto option");
		await act(async () => first.click());
		expect(command).toHaveBeenCalledWith({ type: "set_claude_api_auto_model", modelId: "shared" });
		expect(setModel).not.toHaveBeenCalled();
		expect(setModelRole).not.toHaveBeenCalled();
	});
	it("lists a shared ID once and reopens on the saved route", async () => {
		const ids = ["anthropic", "anthropic-api-key", "anthropic-api-key-2", "openai-codex", "signed-out"];
		const models = ids.map(provider => ({ provider, id: "same", name: "Same" }));
		useModelStore.setState({
			model: models[3],
			providers: ids.map(id => ({
				id,
				name: id === "anthropic-api-key" ? "Studio" : id,
				authenticated: id !== "signed-out",
				disabled: false,
				loginAvailable: false,
				modelCount: 1,
			})),
		});
		await mount(models);
		const tabs = () => Array.from(document.querySelectorAll('[role="tab"]'));
		expect(tabs().map(tab => tab.getAttribute("data-tab-id"))).toEqual(["anthropic", "openai"]);
		const active = () =>
			tabs()
				.find(tab => tab.getAttribute("aria-selected") === "true")
				?.getAttribute("data-tab-id");
		expect(active()).toBe("openai");
		await switchProvider("anthropic");
		expect(document.querySelectorAll('[role="option"]')).toHaveLength(1);
		await act(async () => document.querySelector<HTMLElement>('[role="option"]')?.click());
		expect(setModel).toHaveBeenLastCalledWith("anthropic", "same");
		await act(async () => useModelStore.setState({ model: models[2] }));
		await act(async () => useUiStore.setState({ modelPickerOpen: true }));
		expect(active()).toBe("anthropic");
		expect(document.querySelectorAll('[role="option"]')).toHaveLength(1);
		expect(rows("anthropic-api-key-2")).toHaveLength(1);
		expect(setModelRole).not.toHaveBeenCalled();
	});
	it.each([false, true])(
		"compacts for as long as it takes before it switches to a smaller model (streaming=%s)",
		async streaming => {
			const pending = Promise.withResolvers<ReturnType<typeof ok>>();
			const compact = vi.fn(() => pending.promise);
			Reflect.set(window.omp.rpc, "compact", compact);
			await mount(MODELS.map(model => ({ ...model, contextWindow: 100 })));
			await act(async () =>
				useSessionStore.setState({
					isStreaming: streaming,
					contextUsage: { tokens: 200, contextWindow: 400, percent: 50 },
				}),
			);
			await switchProvider("openai");
			const option = document.querySelector('[data-model-group="recent"] [role="option"]') as unknown as HTMLElement;
			expect(option.querySelector("[data-model-compacts-first]")?.getAttribute("title")).toContain("then switches");
			vi.useFakeTimers();
			try {
				await act(async () => option.click());
				expect(useUiStore.getState().modelPickerOpen).toBe(false);
				if (streaming) {
					expect(compact).not.toHaveBeenCalled();
					await act(async () => useSessionStore.setState({ isStreaming: false }));
				}
				await act(async () => vi.dynamicImportSettled());
				expect(compact).toHaveBeenCalledOnce();
				// The time the switch itself gets to be confirmed does not run while the compaction does.
				await act(async () => {
					await vi.advanceTimersByTimeAsync(READY_WAIT_CAP_MS * 3);
				});
				expect(useModelStore.getState().nextTurn?.target?.model.id).toBe("gpt-5");
				expect(setModel).not.toHaveBeenCalled();
				await act(async () => {
					pending.resolve(ok({}));
					await vi.advanceTimersByTimeAsync(0);
				});
				expect(setModel).toHaveBeenCalledExactlyOnceWith("openai", "gpt-5");
				expect(compact).toHaveBeenCalledOnce();
				expect(useModelStore.getState().nextTurn).toBeNull();
				expect(useSessionStore.getState().isCompacting).toBe(false);
			} finally {
				pending.resolve(ok({}));
				vi.useRealTimers();
				Reflect.deleteProperty(window.omp.rpc, "compact");
			}
		},
	);

	it("switches to a smaller model at once when the tab's agent compacts on no request", async () => {
		const compact = vi.fn(async () => ok({}));
		Reflect.set(window.omp.rpc, "compact", compact);
		try {
			await mount(MODELS.map(model => ({ ...model, contextWindow: 100 })));
			await act(async () =>
				useSessionStore.setState({
					canCompact: false,
					contextUsage: { tokens: 200, contextWindow: 400, percent: 50 },
				}),
			);
			await switchProvider("openai");
			const option = document.querySelector('[data-model-group="recent"] [role="option"]') as unknown as HTMLElement;
			await act(async () => option.click());
			expect(compact).not.toHaveBeenCalled();
			expect(setModel).toHaveBeenCalledExactlyOnceWith("openai", "gpt-5");
		} finally {
			useSessionStore.setState({ canCompact: true });
			Reflect.deleteProperty(window.omp.rpc, "compact");
		}
	});

	it("defers a stock OMP pick until the turn ends", async () => {
		await mount();
		await act(async () => useSessionStore.setState({ isStreaming: true }));
		await switchProvider("openai");
		const option = document.querySelector('[data-model-group="recent"] [role="option"]') as unknown as HTMLElement;
		await act(async () => option.click());
		expect(setModel).not.toHaveBeenCalled();
		expect(useUiStore.getState().modelPickerOpen).toBe(false);
		await act(async () => useSessionStore.setState({ isStreaming: false }));
		expect(setModel).toHaveBeenCalledExactlyOnceWith("openai", "gpt-5");
		expect(setModelRole).not.toHaveBeenCalled();
	});

	// The owner's rule (14 Nov 2026): switching one session's model never changes the default model new sessions open
	// on; only Settings › Models & accounts › Model roles writes `modelRoles.default`.
	it("switches this session only and writes no model role", async () => {
		await mount();
		await switchProvider("openai");
		// A rendered option row (linkedom's element, typed as the DOM's).
		const option = document.querySelector('[data-model-group="recent"] [role="option"]') as unknown as HTMLElement;
		await act(async () => option.click());
		expect(setModel).toHaveBeenCalledWith("openai", "gpt-5");
		expect(setModelRole).not.toHaveBeenCalled();
	});

	it("asks the providers again from its Refresh models button", async () => {
		await mount();
		const refresh = vi.fn(useModelStore.getState().refreshProviders);
		await act(async () => useModelStore.setState({ refreshProviders: refresh }));
		const button = document.querySelector("[data-model-refresh]") as unknown as HTMLElement;
		expect(button.getAttribute("aria-label")).toBe("Refresh models");
		await act(async () => button.click());
		expect(refresh).toHaveBeenCalledWith(true);
	});
});

describe("ModelPicker compact layout", () => {
	it("renders one-line rows: provider mark and name, secondary info off the row", async () => {
		await mount();
		await switchProvider("openai");
		const option = document.querySelector('[data-model-group="recent"] [role="option"]') as unknown as HTMLElement;
		expect(option.querySelector("[data-provider-mark]")).not.toBeNull();
		expect(option.textContent).toBe("GPT-5");
		// No second line: the option holds the mark and one label span only.
		expect(option.querySelectorAll("span").length).toBeLessThanOrEqual(3);
	});

	it("tells an alias from its dated snapshot by the date: both stay, never two rows alike", async () => {
		await mount([
			{ provider: "anthropic", id: "claude-opus-4-5", name: "Claude Opus 4.5" },
			{ provider: "anthropic", id: "claude-opus-4-5-20251101", name: "Claude Opus 4.5" },
			{ provider: "anthropic", id: "claude-sonnet-4-5", name: "Claude Sonnet 4.5" },
			{ provider: "anthropic", id: "claude-sonnet-4-5-20250929", name: "Claude Sonnet 4.5" },
		] as ModelInfo[]);
		const shown = rows("anthropic");
		expect(shown).toEqual(["Opus 4.5", "Opus 4.52025-11-01", "Sonnet 4.5", "Sonnet 4.52025-09-29"]);
		expect(new Set(shown).size).toBe(shown.length);
	});

	it("filters while typing and Enter picks the highlighted row", async () => {
		await mount();
		await switchProvider("openai");
		const input = document.querySelector("input") as unknown as HTMLInputElement;
		const record = input as unknown as Record<string, unknown>;
		const propsKey = Object.getOwnPropertyNames(record).find(key => key.startsWith("__reactProps$"));
		const props = record[propsKey ?? ""] as {
			onChange(event: object): void;
			onKeyDown(event: object): void;
		};
		input.value = "mini";
		await act(async () => props.onChange({ target: input, currentTarget: input }));
		expect(groupNames()).toEqual(["openai"]);
		expect(rows("openai")).toEqual(["GPT mini"]);
		const fresh = record[propsKey ?? ""] as typeof props;
		await act(async () =>
			fresh.onKeyDown({ key: "Enter", preventDefault() {}, nativeEvent: { isComposing: false, keyCode: 13 } }),
		);
		expect(setModel).toHaveBeenCalledWith("openai", "gpt-mini");
	});
});

describe("ModelPicker highlighted row's details", () => {
	it("says the highlighted model's facts as the field's description, following the arrow keys", async () => {
		recent = { selectors: [] };
		await mount();
		await switchProvider("openai");
		const input = document.querySelector("input") as unknown as HTMLInputElement;
		const detail = () => {
			const id = input.getAttribute("aria-describedby");
			return id ? document.getElementById(id)?.textContent : undefined;
		};
		expect(detail()).toContain("GPT-5");
		const record = input as unknown as Record<string, unknown>;
		const propsKey = Object.getOwnPropertyNames(record).find(key => key.startsWith("__reactProps$"));
		const props = record[propsKey ?? ""] as { onKeyDown(event: object): void };
		await act(async () =>
			props.onKeyDown({ key: "ArrowDown", preventDefault() {}, nativeEvent: { isComposing: false, keyCode: 40 } }),
		);
		expect(detail()).toContain("GPT mini");
	});
});

describe("ModelPicker thinking row", () => {
	const slider = () => document.querySelector("[data-model-picker-thinking] [role=slider]") as HTMLElement | null;
	const steps = () =>
		Array.from(document.querySelectorAll("[data-model-picker-thinking] [data-thinking-option]"), dot =>
			dot.getAttribute("data-thinking-option"),
		);
	const key = async (name: string) => {
		const event = new Event("keydown", { bubbles: true, cancelable: true });
		Object.defineProperty(event, "key", { value: name });
		await act(async () => slider()?.dispatchEvent(event));
	};

	it("offers the effort step slider for a model that reasons: model and effort in one place", async () => {
		useModelStore.setState({
			availableThinkingLevels: ["low", "medium", "high"],
			thinkingLevel: "medium",
			thinkingConfigured: "medium",
		});
		await mount();
		expect(steps()).toEqual(["auto", "low", "medium", "high"]);
		expect(
			["aria-valuemin", "aria-valuemax", "aria-valuenow", "aria-valuetext"].map(name =>
				slider()?.getAttribute(name),
			),
		).toEqual(["0", "3", "2", "Medium"]);
		// The held level's name is spelled beside the label.
		expect(document.querySelector("[data-model-picker-thinking] [data-step-value]")?.textContent).toBe("Medium");

		await key("ArrowRight");
		expect(setThinkingLevel).toHaveBeenLastCalledWith("high");
		expect(useModelStore.getState().thinkingConfigured).toBe("high");
		expect(slider()?.getAttribute("aria-valuetext")).toBe("High");
		// A click on a step picks it.
		await act(async () =>
			document.querySelector<HTMLElement>('[data-model-picker-thinking] [data-thinking-option="low"]')?.click(),
		);
		expect(setThinkingLevel).toHaveBeenLastCalledWith("low");
		// The effort pick is not a model pick: the dialog stays and no model switched.
		expect(setModel).not.toHaveBeenCalled();
	});

	it("lists every level from the Thinking level label, and a press on one picks it and closes the list", async () => {
		useModelStore.setState({
			availableThinkingLevels: ["low", "medium", "high", "xhigh", "max"],
			thinkingLevel: "medium",
			thinkingConfigured: "medium",
		});
		await mount();
		const trigger = () =>
			document.querySelector<HTMLElement>("[data-model-picker-thinking] [data-step-list-trigger]");
		expect(trigger()?.textContent).toBe("Thinking level");
		expect(document.querySelector("[data-step-list]")).toBeNull();
		await act(async () => trigger()?.click());
		const rows = Array.from(document.querySelectorAll("[data-step-list] [role=option]"));
		expect(rows.map(row => row.getAttribute("data-step-list-option"))).toEqual([
			"auto",
			"low",
			"medium",
			"high",
			"xhigh",
			"max",
		]);
		expect(rows.filter(row => row.getAttribute("aria-selected") === "true").map(row => row.textContent)).toEqual([
			"3Medium",
		]);
		await act(async () => document.querySelector<HTMLElement>('[data-step-list-option="max"]')?.click());
		expect(setThinkingLevel).toHaveBeenLastCalledWith("max");
		expect(trigger()?.getAttribute("aria-expanded")).toBe("false");
		expect(slider()?.getAttribute("aria-valuetext")).toBe("Max");
		// The picker itself stays open and no model switched.
		expect(setModel).not.toHaveBeenCalled();
		expect(document.querySelector("[data-model-picker-thinking]")).not.toBeNull();
	});

	it("leaves the row out for a model that does not reason", async () => {
		useModelStore.setState({ availableThinkingLevels: [] });
		await mount();
		expect(document.querySelector("[data-model-picker-thinking]")).toBeNull();
	});
});

describe("ModelPicker fast mode toggle", () => {
	const fast = () => document.querySelector<HTMLElement>('[data-model-picker-speed] [data-speed-option="fast"]');

	it("puts a lightning toggle in the thinking header of a model with a faster tier and switches the chat's tier in place", async () => {
		useModelStore.setState({
			availableThinkingLevels: ["low", "medium", "high"],
			thinkingLevel: "medium",
			thinkingConfigured: "medium",
			fastModeSupported: true,
			ultrafastSupported: false,
		});
		command.mockImplementationOnce(async () => ok({ enabled: true, active: true }));
		await mount();
		expect(fast()?.getAttribute("aria-label")).toBe("Fast mode");
		expect(fast()?.getAttribute("aria-pressed")).toBe("false");
		expect(document.querySelector('[data-speed-option="standard"], [data-speed-option="ultrafast"]')).toBeNull();
		// It ends the thinking row's header line: no row of its own.
		expect(fast()?.closest("[data-model-picker-thinking]")).not.toBeNull();
		expect(fast()?.closest("[data-step-slider]")?.querySelector("[data-thinking-label]")).not.toBeNull();

		await act(async () => fast()?.click());
		expect(command).toHaveBeenCalledWith({ type: "set_fast_mode", enabled: true }, undefined);
		expect(useModelStore.getState()).toMatchObject({ fastModeEnabled: true, fastModeActive: true });
		expect(fast()?.getAttribute("aria-pressed")).toBe("true");
		// A speed pick is not a model pick: the dialog stays and no model switched.
		expect(setModel).not.toHaveBeenCalled();

		command.mockImplementationOnce(async () => ok({ enabled: false, active: false }));
		await act(async () => fast()?.click());
		expect(command).toHaveBeenLastCalledWith({ type: "set_fast_mode", enabled: false }, undefined);
		expect(fast()?.getAttribute("aria-pressed")).toBe("false");
	});

	it("keeps the toggle beside its name for a model that has a faster tier but does not reason", async () => {
		useModelStore.setState({ availableThinkingLevels: [], fastModeSupported: true, ultrafastSupported: false });
		await mount();
		expect(document.querySelector("[data-model-picker-thinking]")).toBeNull();
		expect(fast()).not.toBeNull();
		expect(fast()?.closest("[data-model-picker-speed]")?.parentElement?.textContent).toBe("Speed");
	});

	it("shows no toggle for a model without a faster tier", async () => {
		useModelStore.setState({
			availableThinkingLevels: ["low", "medium", "high"],
			fastModeSupported: false,
			ultrafastSupported: false,
		});
		await mount();
		expect(document.querySelector("[data-model-picker-thinking]")).not.toBeNull();
		expect(document.querySelector("[data-model-picker-speed]")).toBeNull();
		expect(document.querySelector("[data-speed-option]")).toBeNull();
	});
});

describe("ModelPicker OpenRouter group", () => {
	const routerModels: ModelInfo[] = [
		{ provider: "openrouter", id: "unknown-a", name: "Unknown A" },
		{ provider: "openrouter", id: "old", name: "Old" },
		{ provider: "openrouter", id: "new-a", name: "New A" },
		{ provider: "openrouter", id: "unknown-b", name: "Unknown B" },
		{ provider: "openrouter", id: "new-b", name: "New B" },
	];
	const disclosure = () =>
		document.querySelector('[data-model-group="openrouter"] button[aria-expanded]') as unknown as HTMLElement;
	const inputProps = () => {
		const input = document.querySelector("input") as unknown as HTMLInputElement;
		const record = input as unknown as Record<string, unknown>;
		const key = Object.getOwnPropertyNames(record).find(name => name.startsWith("__reactProps$")) ?? "";
		return { input, props: record[key] as { onChange(event: object): void; onKeyDown(event: object): void } };
	};
	const key = async (name: string) => {
		await act(async () =>
			inputProps().props.onKeyDown({
				key: name,
				preventDefault() {},
				nativeEvent: { isComposing: false, keyCode: name === "Enter" ? 13 : 40 },
			}),
		);
	};

	it("reveals a raw catalog arriving during a pending read and navigates only its visible options", async () => {
		recent = { selectors: [] };
		const response = Promise.withResolvers<AvailableModelsResult>();
		await mount([], response.promise);
		await key("Enter");
		expect(setModel).not.toHaveBeenCalled();
		await act(async () =>
			useModelStore.setState({ availableModels: routerModels, providers: connectedRows(routerModels) }),
		);
		const { input, props } = inputProps();
		input.value = "new b";
		await act(async () => props.onChange({ target: input, currentTarget: input }));
		expect(rows("openrouter")).toEqual(["New B"]);
		const option = document.querySelector('[role="option"]');
		expect(input.getAttribute("aria-activedescendant")).toBe(option?.getAttribute("id"));
		await key("Enter");
		expect(setModel).toHaveBeenCalledWith("openrouter", "new-b");
		response.resolve({ models: routerModels, discoveryStates: [], refreshPending: false, generation: 1 });
	});

	it("keeps current, recent, search and selection usable while release metadata is pending", async () => {
		const response = Promise.withResolvers<ModelReleaseDatesResult>();
		getModelReleaseDates.mockImplementationOnce(async () => ok(await response.promise));
		recent = { selectors: ["openrouter/old"] };
		useModelStore.setState({ chosenModel: routerModels[2], model: routerModels[2] });
		await mount(routerModels);
		expect(rows("current")).toEqual(["New A"]);
		expect(rows("recent")).toEqual(["Old"]);
		const { input, props } = inputProps();
		input.value = "new b";
		await act(async () => props.onChange({ target: input, currentTarget: input }));
		expect(rows("openrouter")).toEqual(["New B"]);
		await key("Enter");
		expect(setModel).toHaveBeenCalledWith("openrouter", "new-b");
		expect(setModelRole).not.toHaveBeenCalled();
		await act(async () => response.resolve({ dates: {} }));
	});

	it("keeps the catalog selectable when release metadata fails", async () => {
		getModelReleaseDates.mockRejectedValueOnce(new Error("offline"));
		await mount(routerModels);
		await act(async () => disclosure().click());
		expect(rows("openrouter")).toEqual(routerModels.map(model => model.name));
		await key("Enter");
		expect(setModel).toHaveBeenCalledWith("openrouter", "unknown-a");
	});

	it("keeps release ordering across raw catalog pushes and a late date read without restoring removed models", async () => {
		const response = Promise.withResolvers<ModelReleaseDatesResult>();
		getModelReleaseDates.mockImplementationOnce(async () => ok(await response.promise));
		await mount([...MODELS, ...routerModels]);
		await switchProvider("openrouter");
		await act(async () => disclosure().click());
		expect(rows("openrouter")).toEqual(routerModels.map(model => model.name));
		await act(async () =>
			useModelStore.setState({ availableModels: [routerModels[1], routerModels[3], routerModels[4]] }),
		);
		await act(async () => response.resolve({ dates: { old: 100, "new-a": 200, "new-b": 200 } }));
		expect(rows("openrouter")).toEqual(["New B", "Old", "Unknown B"]);
		await act(async () =>
			useModelStore.setState({
				availableModels: [
					routerModels[1],
					{ provider: "anthropic", id: "new-b", name: "Other provider" },
					routerModels[4],
				],
			}),
		);
		expect(rows("openrouter")).toEqual(["New B", "Old"]);
		await switchProvider("anthropic");
		expect(rows("anthropic")).toEqual(["Other provider"]);
	});

	it("folds initially, sorts only OpenRouter, and resets on reopening", async () => {
		recent = { selectors: [] };
		await mount([...MODELS, ...routerModels]);
		await switchProvider("openrouter");
		expect(disclosure().getAttribute("aria-expanded")).toBe("false");
		expect(disclosure().textContent).toContain("5");
		expect(rows("openrouter")).toEqual([]);
		await act(async () => disclosure().click());
		expect(disclosure().getAttribute("aria-expanded")).toBe("true");
		expect(rows("openrouter")).toEqual(["New A", "New B", "Old", "Unknown A", "Unknown B"]);
		expect(rows("openai")).toEqual([]);
		await act(async () => disclosure().click());
		expect(rows("openrouter")).toEqual([]);
		await act(async () => disclosure().click());
		await act(async () => useUiStore.setState({ modelPickerOpen: false }));
		await act(async () => useUiStore.setState({ modelPickerOpen: true }));
		await switchProvider("openrouter");
		expect(disclosure().getAttribute("aria-expanded")).toBe("false");
		expect(rows("openrouter")).toEqual([]);
	});

	it("reveals search results and Enter switches only this session", async () => {
		await mount([...MODELS, ...routerModels]);
		await switchProvider("openrouter");
		const { input, props } = inputProps();
		input.value = "new b";
		await act(async () => props.onChange({ target: input, currentTarget: input }));
		expect(disclosure()).toBeNull();
		expect(rows("openrouter")).toEqual(["New B"]);
		await key("Enter");
		expect(setModel).toHaveBeenCalledWith("openrouter", "new-b");
		expect(setModelRole).not.toHaveBeenCalled();
	});

	it("restores the previous fold state when search is cleared", async () => {
		await mount([...MODELS, ...routerModels]);
		await switchProvider("openrouter");
		const search = async (value: string) => {
			const { input, props } = inputProps();
			input.value = value;
			await act(async () => props.onChange({ target: input, currentTarget: input }));
		};
		await search("new");
		expect(rows("openrouter")).toEqual(["New A", "New B"]);
		await search("");
		expect(disclosure().getAttribute("aria-expanded")).toBe("false");
		expect(rows("openrouter")).toEqual([]);
		await act(async () => disclosure().click());
		await search("new");
		await search("");
		expect(disclosure().getAttribute("aria-expanded")).toBe("true");
		expect(rows("openrouter")).toHaveLength(5);
	});

	it("leaves Enter and arrows to an active IME composition", async () => {
		await mount([...MODELS, ...routerModels]);
		await switchProvider("openrouter");
		const { input, props } = inputProps();
		input.value = "new b";
		await act(async () => props.onChange({ target: input, currentTarget: input }));
		const active = input.getAttribute("aria-activedescendant");
		for (const name of ["ArrowDown", "Enter"]) {
			await act(async () =>
				inputProps().props.onKeyDown({
					key: name,
					preventDefault() {
						throw new Error("IME key was intercepted");
					},
					nativeEvent: { isComposing: true },
				}),
			);
		}
		expect(input.getAttribute("aria-activedescendant")).toBe(active);
		expect(setModel).not.toHaveBeenCalled();
		expect(setModelRole).not.toHaveBeenCalled();
	});

	it("keeps current and recent rows selectable while arrows skip folded rows", async () => {
		recent = { selectors: ["openrouter/old"] };
		useModelStore.setState({ chosenModel: routerModels[2], model: routerModels[2] });
		await mount([...MODELS, ...routerModels]);
		expect(groupNames()[0]).toBe(translate("modelPicker.current"));
		expect(rows("current")).toEqual(["New A"]);
		expect(rows("recent")).toEqual(["Old"]);
		expect(rows("openrouter")).toEqual([]);
		await key("ArrowDown");
		await key("Enter");
		expect(setModel).toHaveBeenCalledWith("openrouter", "old");
		expect(setModelRole).not.toHaveBeenCalled();
	});

	it("keeps arrow navigation within visible rows when the provider is folded", async () => {
		recent = { selectors: [] };
		await mount([...MODELS, ...routerModels]);
		await switchProvider("openai");
		const visible = Array.from(document.querySelectorAll('[role="option"]'));
		for (let i = 0; i < 10; i++) await key("ArrowDown");
		expect(inputProps().input.getAttribute("aria-activedescendant")).toBe(visible.at(-1)?.getAttribute("id"));
		expect(visible.map(row => row.textContent)).toEqual(["GPT-5", "GPT mini"]);
	});

	it("allows picking the current OpenRouter model while folded", async () => {
		useModelStore.setState({ chosenModel: routerModels[2], model: routerModels[2] });
		await mount([...MODELS, ...routerModels]);
		const option = document.querySelector('[data-model-group="current"] [role="option"]') as unknown as HTMLElement;
		await act(async () => option.click());
		expect(setModel).toHaveBeenCalledWith("openrouter", "new-a");
		expect(setModelRole).not.toHaveBeenCalled();
	});

	it("does not add Current for an unavailable OpenRouter model", async () => {
		useModelStore.setState({ chosenModel: routerModels[2], model: routerModels[2] });
		await mount(MODELS);
		expect(groupNames()).not.toContain(translate("modelPicker.current"));
	});
});

describe("ModelPicker on a phone", () => {
	function phone() {
		document.documentElement.dataset.platform = "web";
		Reflect.set(window, "matchMedia", (query: string) => ({
			matches: query === PHONE_QUERY,
			addEventListener: () => {},
			removeEventListener: () => {},
		}));
		// A sheet takes the phone's back gesture (lib/back-layer.ts).
		Reflect.set(window, "history", {
			state: null,
			pushState: () => {},
			replaceState: () => {},
			back: () => window.dispatchEvent(new Event("popstate")),
		});
		resetShellModeForTests();
	}
	afterEach(() => {
		delete document.documentElement.dataset.platform;
		Reflect.deleteProperty(window, "matchMedia");
		resetShellModeForTests();
	});

	it("ends the search row in a close button that closes the sheet", async () => {
		phone();
		await mount();
		expect(document.querySelector('[role="dialog"]')?.getAttribute("data-presentation")).toBe("sheet");
		const close = document.querySelector("[data-model-picker-close]");
		if (!(close instanceof HTMLElement)) throw new Error("Missing the sheet's close button");
		expect(close.getAttribute("aria-label")).toBe(translate("common.close"));
		expect(close.previousElementSibling?.hasAttribute("data-model-refresh")).toBe(true);
		await act(async () => close.click());
		expect(useUiStore.getState().modelPickerOpen).toBe(false);
	});

	it("has no close button in a desktop window, where the picker is a popover on the composer", async () => {
		await mount();
		expect(document.querySelector("[data-model-option]")).not.toBeNull();
		expect(document.querySelector("[data-model-picker-close]")).toBeNull();
	});

	it("is a sheet as tall as its rows, capped under the full screen", async () => {
		phone();
		await mount();
		expect(document.querySelector('[role="dialog"]')?.classList.contains("omp-dialog-size-picker-compact")).toBe(
			true,
		);
		const css = readFileSync(new URL("../../styles/sheets.css", import.meta.url), "utf8");
		const fullHeight = /html\[data-shell="phone"\] \.omp-dialog-panel--sheet:is\(([^)]*)\) \{\s*height:/.exec(css);
		expect(fullHeight?.[1]).toContain(".omp-dialog-size-picker,");
		expect(fullHeight?.[1]).not.toContain("picker-compact");
		expect(
			/\.omp-dialog-panel--sheet\.omp-dialog-size-picker-compact \{\s*max-height: min\(72dvh, calc\(100dvh - var\(--kb-inset\)/.exec(
				css,
			),
		).not.toBeNull();
	});
});
