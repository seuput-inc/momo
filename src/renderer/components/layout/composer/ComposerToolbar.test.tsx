/**
 * The toolbar's own contracts: Send and Stop are ONE button in one slot (send-slot.ts), whose node stays while a turn
 * starts or ends or a draft appears, and nothing waits beside it; while a turn runs with a draft its right click (a
 * long press on touch) offers a Stop that keeps the draft; Send names the steering action while a turn runs; the
 * dictation "Stop and send" arrow takes the button's place; the model chip says `Model · Thinking`; and the tooltips
 * carry their chords. The pixel claims are measured in e2e/composer-toolbar.e2e.ts.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { AccountsListResponse, RegisteredAccount } from "../../../../shared/accounts";
import { I18nProvider, loadLocale, setLanguageOverride, translate } from "../../../lib/i18n";
import { formatShortcut } from "../../../lib/keymap";
import { useAccountsStore } from "../../../stores/accounts";
import { useModelStore } from "../../../stores/model";
import { useOrchestrationStore } from "../../../stores/orchestration";
import { useSessionStore } from "../../../stores/session";
import { useSettingsStore } from "../../../stores/settings";
import { useTabsStore } from "../../../stores/tabs";
import { useUiStore } from "../../../stores/ui";
import type { ComposerToolbarProps } from "./ComposerToolbar";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});
Reflect.set(HTMLElement.prototype, "scrollIntoView", () => {});
const events = new Proxy({}, { get: () => vi.fn(() => () => {}) });
const ok = (data: unknown) => ({ type: "response", command: "x", success: true, data });
Reflect.set(window, "omp", {
	rpc: {
		getJobs: vi.fn(async () => ok({ rows: [] })),
		getSettings: vi.fn(async () => ok({ values: {} })),
		getDelegation: vi.fn(async () => ok({ mode: "default" })),
	},
	prefs: { get: vi.fn(async () => undefined), set: vi.fn(async () => {}) },
	events,
});

const { createRoot } = await import("react-dom/client");
const { ComposerToolbar } = await import("./ComposerToolbar");

let container: HTMLElement;
let root: Root;

const baseProps: ComposerToolbarProps = {
	routeReady: true,
	touchInput: false,
	onOpenFilePicker: () => {},
	fileInputRef: { current: null },
	onFilesPicked: () => {},
	onOpenHistory: () => {},
	onOpenSkills: () => {},
	composerMode: undefined,
	queued: false,
	queueSplitCount: 0,
	dictationPhase: "idle",
	onMic: () => {},
	onMicDown: () => {},
	onMicUp: () => {},
	onStopAndSend: () => {},
	stoppable: false,
	hasDraft: true,
	sendDisabled: false,
	onStop: () => {},
	onSend: () => {},
};

async function render(props: Partial<ComposerToolbarProps> = {}): Promise<void> {
	if (!container) {
		container = document.createElement("div") as unknown as HTMLElement;
		document.body.appendChild(container as never);
		root = createRoot(container as unknown as Element);
	}
	await act(async () => {
		root.render(
			<I18nProvider>
				<ComposerToolbar {...baseProps} {...props} />
			</I18nProvider>,
		);
	});
	await act(async () => {});
}

const slot = (name: string) => container.querySelector(`[data-slot="${name}"]`) as unknown as HTMLElement;
const button = () => slot("send").querySelector("button") as unknown as HTMLButtonElement;

afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
	container = undefined as never;
	document.body.innerHTML = "";
	useSessionStore.getState().reset();
	useModelStore.getState().reset();
	useSettingsStore.setState({ sttEnabled: false });
	useTabsStore.getState().reset();
	useUiStore.getState().closeRunSettings();
});

/** Hover the element past the tooltip delay and return the bubble's text. */
async function tooltipOf(element: Element | null | undefined): Promise<string> {
	// Past the hover delay on fake time: a real 520 ms wait made this file's slowest test 1.6 s.
	vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
	try {
		await act(async () => {
			element?.dispatchEvent(new Event("pointerover", { bubbles: true }));
			await vi.advanceTimersByTimeAsync(520);
		});
	} finally {
		vi.useRealTimers();
	}
	return document.querySelector('[role="tooltip"]')?.textContent ?? "";
}

async function contextMenu(element: Element): Promise<void> {
	await act(async () => {
		element.dispatchEvent(new Event("contextmenu", { bubbles: true, cancelable: true }));
	});
}

interface Row {
	name: string;
	streaming: boolean;
	props: Partial<ComposerToolbarProps>;
	label: string;
	disabled: boolean;
	state: string;
	stopHint: boolean;
}

const STATES: Row[] = [
	{
		name: "idle, empty draft: a disabled Send",
		streaming: false,
		props: { hasDraft: false, sendDisabled: true },
		label: "input.send",
		disabled: true,
		state: "send",
		stopHint: false,
	},
	{
		name: "typing: Send",
		streaming: false,
		props: { hasDraft: true, sendDisabled: false },
		label: "input.send",
		disabled: false,
		state: "send",
		stopHint: false,
	},
	{
		name: "a turn runs, empty draft: Stop",
		streaming: true,
		props: { stoppable: true, hasDraft: false, sendDisabled: true },
		label: "input.abort",
		disabled: false,
		state: "stop",
		stopHint: false,
	},
	{
		name: "a turn runs with a draft: Send, which still offers Stop",
		streaming: true,
		props: { stoppable: true, hasDraft: true, sendDisabled: false },
		label: "input.send",
		disabled: false,
		state: "send",
		stopHint: true,
	},
];

describe("orchestration in the Run chip", () => {
	it.each([
		["en", "Orchestration"],
		["ko", "오케스트레이션"],
	] as const)("holds host-scoped role settings in %s, with no Workflow button of its own", async (lang, label) => {
		const { useRemoteStore } = await import("../../../stores/remote");
		const { setFocusedSessionRuntime } = await import("../../../stores/session-runtime-context");
		const device = lang === "ko" ? "host-id" : undefined;
		const previous = Reflect.get(window, "omp");
		const account = {
			id: "work",
			status: { state: "ready" },
			enabled: true,
			label: "Work",
			storage: { kind: "omp_profile", isolated: true },
			backend: { kind: "omp" },
			cachedModels: [{ id: "model", name: "Work model", provider: "openai" }],
		};
		// An older desktop can send a deleted Worker account. Saving another role must
		// clear it from the entire payload while retaining the selected model.
		const removed = { accountId: "removed", modelId: "old" };
		const initial = useOrchestrationStore.getState().config;
		const config = { ...initial, worker: removed, fallback: { ...initial.fallback, defaultChain: [removed] } };
		const update = vi.fn(async ({ config: next }) => ({ ok: true, config: next, revision: 2 }));
		const api = {
			accounts: { list: async () => ({ accounts: [account], revision: 1 }) },
			orchestration: { get: async () => ({ config, revision: 1 }), update },
		};
		const target = vi.fn(() => api);
		await loadLocale(lang);
		setLanguageOverride(lang);
		useTabsStore.setState({ activeTabId: "pane", tabs: [{ id: "pane", device }] as never });
		setFocusedSessionRuntime("pane");
		useRemoteStore.setState({ state: { hosts: [{ deviceId: device, name: "데스크탑", state: "online" }] } as never });
		Reflect.set(window, "omp", { ...previous, ...(device ? {} : api), accountTarget: target });
		try {
			await render();
			// One trigger: the Workflow button was folded into the Run chip (#253).
			expect(container.querySelector(`button[aria-label="${label}"]`)).toBeNull();
			expect(container.querySelector("[data-orchestration-trigger]")).toBeNull();
			const trigger = container.querySelector<HTMLButtonElement>("[data-run-settings-trigger]");
			expect(trigger).toBeTruthy();
			await act(async () => {
				trigger?.click();
				await vi.dynamicImportSettled();
			});
			const panel = document.querySelector(`[role="dialog"] [data-orchestration-section][aria-label="${label}"]`);
			expect(panel?.querySelectorAll("[data-orchestration-role]")).toHaveLength(5);
			expect(panel?.textContent).toContain(lang === "ko" ? "이미지 생성" : "Image generation");
			if (device) {
				expect(target).toHaveBeenCalledWith(device);
				expect(panel?.textContent).toContain("데스크탑");
			}
			for (const role of ["review", "worker", "fastHelper", "design", "image"]) {
				const trigger = panel?.querySelector<HTMLButtonElement>(
					`[data-orchestration-role="${role}"] [data-role-model]`,
				);
				await act(async () => trigger?.click());
				const model = document.querySelector<HTMLButtonElement>('[data-model-id="model"]');
				expect(model?.textContent).toContain("Work model");
				await act(async () => {
					model?.click();
					await vi.dynamicImportSettled();
				});
				if (role === "review") {
					expect(update).toHaveBeenCalledWith(
						expect.objectContaining({
							expectedRevision: 1,
							config: expect.objectContaining({
								worker: null,
								fallback: expect.objectContaining({ defaultChain: [] }),
							}),
						}),
					);
				}
				expect(update).toHaveBeenLastCalledWith(
					expect.objectContaining({
						config: expect.objectContaining({
							[role]: expect.objectContaining({ accountId: "work", modelId: "model" }),
						}),
					}),
				);
			}
			const footer = panel?.querySelector<HTMLButtonElement>(
				`[data-orchestration-settings][aria-label="${translate("orchestration.allSettings")}"]`,
			);
			expect(footer).toBeTruthy();
			await act(async () => footer?.click());
			expect(useUiStore.getState().settingsTab).toBe("orchestration");
			expect(useTabsStore.getState().activeTabId).toBe("pane");
		} finally {
			Reflect.set(window, "omp", previous);
			setFocusedSessionRuntime(null);
			await act(async () => setLanguageOverride(null));
			useAccountsStore.getState().reset();
			useOrchestrationStore.getState().reset();
			useRemoteStore.setState({ state: null });
		}
	});
});

describe("one action button", () => {
	it.each(STATES)("$name", async row => {
		await act(async () => useSessionStore.setState({ isStreaming: row.streaming }));
		await render(row.props);
		expect(button().getAttribute("aria-label")).toBe(translate(row.label));
		expect(button().disabled).toBe(row.disabled);
		expect(button().getAttribute("data-send-state")).toBe(row.state);
		expect(button().querySelector("[data-send-stop-hint]") !== null).toBe(row.stopHint);
		expect(button().hasAttribute("aria-describedby")).toBe(row.stopHint);
		// While a turn runs Send steers by default; no lane chip exists, and no slot is held for one (or for Stop).
		expect(button().getAttribute("data-send-lane")).toBe(row.streaming && row.state === "send" ? "steer" : null);
		expect(container.querySelector("[data-send-mode]")).toBeNull();
		expect(slot("send").querySelectorAll("button").length).toBe(1);
		expect(container.querySelector('[data-slot="stop"], [data-slot="steer"], .omp-composer-slot')).toBeNull();
	});

	it("is the same node through idle, typing, a running turn and typing during it", async () => {
		await render({ hasDraft: false, sendDisabled: true });
		const node = button();
		for (const row of STATES) {
			await act(async () => useSessionStore.setState({ isStreaming: row.streaming }));
			await render(row.props);
			expect(button()).toBe(node);
		}
	});

	it("runs Stop as Stop and Send as Send", async () => {
		const onStop = vi.fn();
		const onSend = vi.fn();
		await act(async () => useSessionStore.setState({ isStreaming: true }));
		await render({ stoppable: true, hasDraft: false, sendDisabled: true, onStop, onSend });
		await act(async () => button().dispatchEvent(new Event("click", { bubbles: true })));
		expect(onStop).toHaveBeenCalledTimes(1);
		await render({ stoppable: true, hasDraft: true, sendDisabled: false, onStop, onSend });
		await act(async () => button().dispatchEvent(new Event("click", { bubbles: true })));
		expect(onSend).toHaveBeenCalledTimes(1);
		expect(onStop).toHaveBeenCalledTimes(1);
	});

	it.each([false, true])(
		"offers Stop on a long press / right click while a turn runs with a draft, never sending (touch %s)",
		async touchInput => {
			const onStop = vi.fn();
			const onSend = vi.fn();
			await act(async () => useSessionStore.setState({ isStreaming: true }));
			await render({ stoppable: true, hasDraft: true, sendDisabled: false, onStop, onSend, touchInput });
			const hint = document.getElementById(button().getAttribute("aria-describedby") ?? "");
			expect(hint?.textContent).toBe(
				translate(touchInput ? "input.send.stopHintTouch" : "input.send.stopHintDesktop"),
			);
			await contextMenu(button());
			const items = Array.from(document.querySelectorAll("[data-menu-item]")) as unknown as HTMLElement[];
			expect(items.length).toBe(1);
			expect(items[0]?.textContent).toContain(translate("input.abort"));
			expect(items[0]?.textContent).toContain(translate("input.stopKeepsDraft"));
			await act(async () => items[0]?.dispatchEvent(new Event("click", { bubbles: true })));
			expect(onStop).toHaveBeenCalledTimes(1);
			expect(onSend).not.toHaveBeenCalled();
			expect(document.querySelector("[data-menu-item]")).toBeNull();
		},
	);

	it("has no long-press menu while it is Stop or no turn runs", async () => {
		await render({ hasDraft: true });
		await contextMenu(button());
		expect(document.querySelector("[data-menu-item]")).toBeNull();
		await act(async () => useSessionStore.setState({ isStreaming: true }));
		await render({ stoppable: true, hasDraft: false, sendDisabled: true });
		await contextMenu(button());
		expect(document.querySelector("[data-menu-item]")).toBeNull();
	});

	it("forgets an open Stop menu once the turn ends: the next turn's draft never reopens it", async () => {
		await act(async () => useSessionStore.setState({ isStreaming: true }));
		await render({ stoppable: true, hasDraft: true });
		await contextMenu(button());
		expect(document.querySelector("[data-menu-item]")).not.toBeNull();
		await act(async () => useSessionStore.setState({ isStreaming: false }));
		await render({ stoppable: false, hasDraft: true });
		expect(document.querySelector("[data-menu-item]")).toBeNull();
		await act(async () => useSessionStore.setState({ isStreaming: true }));
		await render({ stoppable: true, hasDraft: true });
		expect(document.querySelector("[data-menu-item]")).toBeNull();
	});

	it("puts the dictation 'Stop and send' arrow in the button's place", async () => {
		await render({ dictationPhase: "recording" });
		const dictation = slot("send").querySelector("[data-dictation-send]");
		expect(dictation).not.toBeNull();
		expect(slot("send").querySelectorAll("button").length).toBe(1);
	});
});

describe("model chip", () => {
	it("keeps the full GPT name in the title and accessible name beside the compact label", async () => {
		const model = { provider: "openai-codex", id: "gpt-6.3-astra", name: "GPT-6.3-Astra" };
		useModelStore.setState({ model });
		await render();
		const chip = container.querySelector("button[data-model-chip]");
		expect(chip?.querySelector('[data-provider-mark="openai"]')).not.toBeNull();
		expect(chip?.querySelector(".omp-composer-model-label")?.textContent).toBe("6.3 Astra");
		expect(chip?.getAttribute("title")).toBe(model.name);
		expect(chip?.querySelector(".sr-only")?.textContent).toContain(model.name);
	});

	it("says Model · Thinking and spells both in its name; data-model-chip stays", async () => {
		useModelStore.setState({
			model: { provider: "acme", id: "sonnet-5-5", name: "Sonnet 5.5" },
			availableThinkingLevels: ["low", "medium", "high"],
			thinkingLevel: "medium",
			thinkingConfigured: "auto",
		});
		await render();
		const chip = container.querySelector("button[data-model-chip]") as unknown as HTMLElement;
		expect(chip.querySelector(".omp-composer-model-label")?.textContent).toBe("Sonnet 5.5");
		expect(chip.querySelector(".omp-composer-effort")?.textContent).toBe(
			`· ${translate("input.thinking.name.auto")}`,
		);
		expect(chip.querySelector(".sr-only")?.textContent).toBe(
			translate("input.modelLabelThinking", { model: "Sonnet 5.5", level: translate("input.thinking.name.auto") }),
		);
	});

	it.each(["ko", "en"] as const)(
		"keeps Auto alone on the chip, in its accessible name and in its tooltip in %s",
		async lang => {
			await loadLocale(lang);
			setLanguageOverride(lang);
			try {
				useModelStore.setState({
					model: { provider: "anthropic", id: "claude-sonnet-5-5", name: "Claude Sonnet 5.5" },
					availableThinkingLevels: ["low", "medium", "high"],
					nativeBackend: true,
					thinkingLevel: "high",
					thinkingConfigured: "auto",
					thinkingAutoResolved: "high",
				});
				await render();
				const chip = container.querySelector("button[data-model-chip]") as unknown as HTMLElement;
				expect(chip.querySelector(".omp-composer-model-label")?.textContent).toBe("Sonnet 5.5");
				const auto = lang === "ko" ? "자동" : "Auto";
				expect(chip.querySelector(".omp-composer-effort")?.textContent).toBe(`· ${auto}`);
				expect(chip.querySelector(".sr-only")?.textContent).toBe(
					translate("input.modelLabelThinking", { model: "Claude Sonnet 5.5", level: auto }),
				);
				const tip = await tooltipOf(chip);
				expect(tip).toContain(
					translate("input.modelTooltipThinking", {
						name: "Claude Sonnet 5.5",
						id: "claude-sonnet-5-5",
						level: auto,
					}),
				);
				await act(async () => useModelStore.setState({ thinkingLevel: "low", thinkingAutoResolved: "low" }));
				expect(chip.querySelector(".omp-composer-effort")?.textContent).toBe(`· ${auto}`);
			} finally {
				await act(async () => setLanguageOverride(null));
			}
		},
	);

	it("marks a Fast or Ultrafast chat on the chip and says so in its name and tooltip", async () => {
		useModelStore.setState({
			model: { provider: "acme", id: "gpt-5-5", name: "GPT 5.5" },
			availableThinkingLevels: [],
			fastModeSupported: true,
			ultrafastSupported: true,
		});
		await render();
		const chip = () => container.querySelector("button[data-model-chip]") as unknown as HTMLElement;
		// Standard: no glyph, nothing said.
		expect(chip().querySelector("[data-model-speed]")).toBeNull();
		expect(chip().querySelector(".sr-only")?.textContent).not.toContain(translate("input.fast.on"));

		await act(async () => useModelStore.setState({ fastModeEnabled: true }));
		expect(chip().querySelector("[data-model-speed]")?.getAttribute("data-model-speed")).toBe("fast");
		expect(chip().querySelector(".sr-only")?.textContent).toContain(translate("input.fast.on"));
		expect(await tooltipOf(chip())).toContain(translate("input.fast.on"));

		await act(async () => useModelStore.setState({ ultrafastEnabled: true }));
		expect(chip().querySelector("[data-model-speed]")?.getAttribute("data-model-speed")).toBe("ultrafast");
		expect(chip().querySelector(".sr-only")?.textContent).toContain(translate("input.ultrafast.on"));
	});

	it("keeps the person's model while a fallback answers, and says the turn runs on the stand-in", async () => {
		const fable = { provider: "anthropic", id: "claude-fable-5-2", name: "Claude Fable 5.2" };
		const sol = { provider: "openai-codex", id: "gpt-6.1-sol", name: "GPT-6.1 SOL" };
		// What main's get_state reports while stock runs the stand-in: `model` answers, `chosenModel` is the pick.
		useModelStore.setState({ model: sol, chosenModel: fable, availableThinkingLevels: [] });
		useSessionStore.setState({ isStreaming: true });
		await render();
		const chip = () => container.querySelector("button[data-model-chip]") as unknown as HTMLElement;
		expect(chip().querySelector(".omp-composer-model-label")?.textContent).toBe("Fable 5.2");
		expect(chip().hasAttribute("data-model-standin")).toBe(true);
		const runs = translate("input.modelStandIn", { model: "GPT-6.1 SOL", chosen: "Claude Fable 5.2" });
		expect(chip().querySelector(".sr-only")?.textContent).toContain(runs);
		expect(await tooltipOf(chip())).toContain(runs);

		await act(async () => useSessionStore.setState({ isStreaming: false }));
		expect(chip().querySelector(".sr-only")?.textContent).toContain(
			translate("input.modelStoodIn", { model: "GPT-6.1 SOL", chosen: "Claude Fable 5.2" }),
		);

		// Stock went back to the person's model: the mark and the sentence go, the name stays.
		await act(async () => useModelStore.setState({ model: fable, chosenModel: null }));
		expect(chip().hasAttribute("data-model-standin")).toBe(false);
		expect(chip().querySelector(".omp-composer-model-label")?.textContent).toBe("Fable 5.2");
		expect(chip().querySelector(".sr-only")?.textContent).not.toContain("GPT-6.1 SOL");
	});

	it("says in the tooltip, too, that a fallback answers for the account's model", async () => {
		const prevOmp = (window as unknown as { omp: Record<string, unknown> }).omp;
		const fable = { provider: "anthropic", id: "claude-fable-5-2", name: "Claude Fable 5.2" };
		const sol = { provider: "openai-codex", id: "gpt-6.1-sol", name: "GPT-6.1 SOL" };
		const omp = {
			id: "acct_omp",
			kind: "omp" as const,
			backend: { kind: "omp" as const },
			label: "OMP",
			enabled: true,
			identity: {},
			storage: { kind: "omp_profile" as const, isolated: false },
			customBaseUrl: null,
			cachedModels: [fable],
			status: { state: "ready" as const },
			createdAtMs: 1,
			updatedAtMs: 1,
			lastVerifiedAtMs: 1,
		};
		Reflect.set(window, "omp", {
			...prevOmp,
			accounts: { list: vi.fn(async () => ({ accounts: [omp], revision: 1 })) },
			orchestration: { get: vi.fn(async () => ({ config: useOrchestrationStore.getState().config, revision: 1 })) },
		});
		useAccountsStore.getState().reset();
		useOrchestrationStore.getState().reset();
		useModelStore.setState({ model: sol, chosenModel: fable, availableThinkingLevels: [] });
		try {
			await render();
			await act(async () => {});
			const chip = container.querySelector("button[data-model-chip]") as unknown as HTMLElement;
			// The OMP account's mark is Momo's own, so the name stays whole.
			expect(chip.querySelector(".omp-composer-model-label")?.textContent).toBe("Claude Fable 5.2");
			expect(chip.hasAttribute("data-model-standin")).toBe(true);
			const stood = translate("input.modelStoodIn", { model: "GPT-6.1 SOL", chosen: "Claude Fable 5.2" });
			expect(chip.querySelector(".sr-only")?.textContent).toContain(stood);
			expect(await tooltipOf(chip)).toContain(stood);
		} finally {
			Reflect.set(window, "omp", prevOmp);
			useAccountsStore.getState().reset();
			useOrchestrationStore.getState().reset();
		}
	});

	it.each(["stock", "bot", "before hydration", "paired"])(
		"keeps the open %s tab's model across account additions, new defaults and catalog reloads",
		async scenario => {
			const previous = Reflect.get(window, "omp");
			const neon = { id: "gemini-4-neon", name: "Gemini 4 Neon", provider: "google" };
			const other = { id: "other", name: "Another model", provider: "google" };
			const profile: RegisteredAccount = {
				id: "existing",
				kind: "omp",
				backend: { kind: "omp" },
				label: "OMP",
				enabled: true,
				storage: { kind: "omp_profile", isolated: true },
				cachedModels: [{ ...neon, subProvider: neon.provider }],
				status: { state: "ready" },
				createdAtMs: 1,
				updatedAtMs: 1,
			};
			const account: RegisteredAccount =
				scenario === "bot"
					? {
							...profile,
							kind: "provider_cli",
							backend: { kind: "provider_cli", provider: "antigravity" },
							storage: { kind: "managed_cli_home", isolated: true },
							cachedModels: [neon],
						}
					: profile;
			const added = {
				...profile,
				id: "added",
				cachedModels: [other, { ...neon, name: "Other account", subProvider: "google" }],
			};
			let push!: (snapshot: AccountsListResponse) => void;
			const setSelection = vi.fn();
			Reflect.set(window, "omp", {
				...previous,
				tabs: { setSelection },
				accounts: {
					list: async () => ({ accounts: [account], revision: 1 }),
					onChanged: (cb: typeof push) => {
						push = cb;
						return () => {};
					},
				},
				orchestration: { get: async () => ({ config: useOrchestrationStore.getState().config, revision: 1 }) },
			});
			useAccountsStore.getState().reset();
			useOrchestrationStore.getState().reset();
			try {
				const tabId = "held";
				const paired = scenario === "paired";
				const owner = paired ? "remote-account" : account.id;
				const selection = { accountId: owner, modelId: neon.id, subProvider: neon.provider };
				const status = {
					tabId,
					cwd: "",
					status: "ready" as const,
					kind: "chat" as const,
					device: paired ? "host" : undefined,
					botChatId: scenario === "bot" ? "bot" : undefined,
					...(scenario === "before hydration" ? selection : { accountId: owner }),
				};
				useTabsStore.getState().applyTabStatus(status);
				useTabsStore.setState({ activeTabId: tabId });
				if (paired) useAccountsStore.getState().recordTabSelection(tabId, selection);
				if (scenario === "bot")
					useAccountsStore.getState().recordTabSelection(tabId, { accountId: owner, modelId: other.id });
				if (scenario !== "before hydration")
					useModelStore.setState({ model: neon, accountId: scenario === "stock" ? null : owner });
				await useAccountsStore.getState().load();
				await render();
				const label = () => container.querySelector(".omp-composer-model-label")?.textContent;
				const initial = label();
				expect(initial).toContain("4 Neon");
				await act(async () => {
					push({ accounts: [added, account], revision: 2 });
					useOrchestrationStore.getState().applySnapshot({
						config: {
							...useOrchestrationStore.getState().config,
							defaultCoordinator: { accountId: added.id, modelId: other.id },
						},
						revision: 2,
					});
				});
				expect(label()).toBe(initial);
				if (paired) expect(useAccountsStore.getState().selectionByTab[tabId]).toEqual(selection);
				for (const [index, cachedModels] of [[other], [other, ...account.cachedModels]].entries()) {
					await act(async () => {
						push({ accounts: [{ ...account, cachedModels }, added], revision: 3 + index });
						useModelStore.getState().applyCatalogUpdate({
							type: "model_catalog_update",
							models: cachedModels,
							generation: index + 1,
							providers: [],
							discoveryStates: [],
							refreshPending: false,
						});
					});
					expect(label()).toBe(initial);
				}
				if (scenario !== "before hydration") expect(useModelStore.getState().model).toBe(neon);
				expect(setSelection).not.toHaveBeenCalled();
			} finally {
				Reflect.set(window, "omp", previous);
				await act(async () => {
					useAccountsStore.getState().reset();
					useOrchestrationStore.getState().reset();
				});
			}
		},
	);

	it("does not flash stale host/OMP models while accounts are loading and names only the model (no account) with several accounts of one provider", async () => {
		const prevOmp = (window as unknown as { omp: Record<string, unknown> }).omp;
		let resolveList: ((value: { accounts: unknown[]; revision: number }) => void) | null = null;
		const listPromise = new Promise<{ accounts: unknown[]; revision: number }>(resolve => {
			resolveList = resolve;
		});
		const twoClaudeAccounts = [
			{
				id: "acct_personal",
				kind: "provider_cli" as const,
				backend: { kind: "provider_cli" as const, provider: "claude_code" as const },
				label: "Claude Code",
				enabled: true,
				identity: { email: "home@example.test" },
				storage: { kind: "managed_cli_home" as const, isolated: true },
				customBaseUrl: null,
				cachedModels: [{ id: "claude-sonnet-4-6", name: "Claude Sonnet 4.6", provider: "anthropic" }],
				status: { state: "ready" as const },
				createdAtMs: 1,
				updatedAtMs: 1,
				lastVerifiedAtMs: 1,
			},
			{
				id: "acct_work",
				kind: "provider_cli" as const,
				backend: { kind: "provider_cli" as const, provider: "claude_code" as const },
				label: "Claude Code",
				enabled: true,
				identity: { email: "work@example.test" },
				storage: { kind: "managed_cli_home" as const, isolated: true },
				customBaseUrl: null,
				cachedModels: [{ id: "claude-opus-4-6", name: "Claude Opus 4.6", provider: "anthropic" }],
				status: { state: "ready" as const },
				createdAtMs: 2,
				updatedAtMs: 2,
				lastVerifiedAtMs: 2,
			},
		];
		Reflect.set(window, "omp", {
			...prevOmp,
			accounts: { list: vi.fn(() => listPromise) },
			orchestration: { get: vi.fn(async () => ({ config: useOrchestrationStore.getState().config, revision: 1 })) },
		});
		useAccountsStore.getState().reset();
		useOrchestrationStore.getState().reset();
		// Stale model sitting in useModelStore before accounts resolve must NOT flash.
		useModelStore.setState({
			model: { provider: "anthropic", id: "claude-fable-5-2", name: "Claude Fable 5.2" },
			availableThinkingLevels: [],
		});
		try {
			await render();
			const chip = () => container.querySelector("button[data-model-chip]") as unknown as HTMLElement;
			expect(chip().querySelector(".omp-composer-model-label")?.textContent).toBe(translate("input.chooseModel"));

			// Resolve accounts: the pill names the model alone, never the account's label or email (#54).
			await act(async () => {
				resolveList?.({
					accounts: [
						...twoClaudeAccounts,
						{
							...twoClaudeAccounts[0],
							id: "codex",
							backend: { kind: "provider_cli", provider: "codex" },
							identity: null,
						},
					],
					revision: 1,
				});
				await listPromise;
			});
			expect(chip().querySelector(".omp-composer-model-label")?.textContent).toBe("Sonnet 4.6");
			expect(chip().textContent).not.toContain("home@example.test");
			expect(chip().querySelector(".omp-composer-model-account")).toBeNull();
		} finally {
			Reflect.set(window, "omp", prevOmp);
			useAccountsStore.getState().reset();
			useOrchestrationStore.getState().reset();
		}
	});
});

describe("tooltips with chords", () => {
	it("names the steering action unless the draft explicitly queues a follow-up", async () => {
		await act(async () => useSessionStore.setState({ isStreaming: true }));
		await render({ stoppable: true });
		expect(await tooltipOf(slot("send").querySelector("button"))).toContain(translate("input.send.tipSteer"));
		await render({ stoppable: true, queued: true });
		expect(button().getAttribute("data-send-lane")).toBe("followUp");
		expect(await tooltipOf(slot("send").querySelector("button"))).toContain(translate("input.send.tipFollowUp"));
	});

	it("says on the desktop how to stop without losing the draft", async () => {
		await act(async () => useSessionStore.setState({ isStreaming: true }));
		await render({ stoppable: true });
		expect(await tooltipOf(button())).toContain(translate("input.send.stopHintDesktop"));
	});

	it("shows Stop's Esc and the model's ⌥M; the Run chip names no thinking chord, since thinking is not in it", async () => {
		await act(async () => useSessionStore.setState({ isStreaming: true }));
		await render({ stoppable: true, hasDraft: false, sendDisabled: true });
		expect(await tooltipOf(container.querySelector("button[data-model-chip]"))).toContain(formatShortcut("⌥M"));
		await act(async () =>
			container.querySelector("button[data-model-chip]")?.dispatchEvent(new Event("pointerout", { bubbles: true })),
		);
		expect(await tooltipOf(button())).toContain(formatShortcut("Esc"));
		await act(async () => button().dispatchEvent(new Event("pointerout", { bubbles: true })));
		const run = await tooltipOf(container.querySelector("button[data-run-settings-trigger]"));
		// Thinking lives in the model picker now; the Run chip's tooltip is its state alone.
		expect(run).not.toContain(formatShortcut("⌃T"));
		expect(run).not.toContain(formatShortcut("⌥⇧T"));
	});
});

describe("dictation button", () => {
	it("is red through data-recording and uses a mic-off glyph while a turn runs, never a second Stop square", async () => {
		useSettingsStore.setState({ sttEnabled: true });
		await render({ dictationPhase: "recording" });
		const mic = container.querySelector(".omp-composer-mic") as unknown as HTMLElement;
		expect(mic.hasAttribute("data-recording")).toBe(true);
		// Idle: the pulsing square.
		expect(mic.querySelector(".omp-pulse-dot")).not.toBeNull();

		await act(async () => useSessionStore.setState({ isStreaming: true }));
		await render({ dictationPhase: "recording", stoppable: true });
		expect(mic.querySelector(".omp-pulse-dot")).toBeNull();
		expect(mic.querySelector("svg")?.getAttribute("class")).toContain("lucide-mic-off");
	});
});

describe("+ menu Dictation item", () => {
	const items = () => Array.from(document.querySelectorAll("[data-menu-item]")) as unknown as HTMLElement[];
	async function openMenu(): Promise<void> {
		const add = container.querySelector('button[aria-label="Attach and more"]') as unknown as HTMLElement;
		await act(async () => {
			add.dispatchEvent(new Event("click", { bubbles: true, cancelable: true }));
		});
	}

	it("names the action while dictation is off, on one line, and opens Settings without writing the setting", async () => {
		await render();
		await openMenu();
		const item = items().find(entry => entry.textContent?.includes(translate("voice.menu.enable")));
		expect(item?.textContent?.trim()).toBe(translate("voice.menu.enable"));
		await act(async () => {
			item?.dispatchEvent(new Event("click", { bubbles: true, cancelable: true }));
		});
		expect(useUiStore.getState().destination).toBe("settings");
		expect(useUiStore.getState().settingsTab).toBe("agent:setting-stt.enabled");
		expect(useSettingsStore.getState().sttEnabled).toBe(false);
	});

	it("is gone once dictation is on: the mic button takes over", async () => {
		useSettingsStore.setState({ sttEnabled: true });
		await render();
		await openMenu();
		expect(items().some(entry => entry.textContent?.includes(translate("voice.menu.enable")))).toBe(false);
	});
});

describe("editing a queued message", () => {
	it("turns Send into a check named Save changes, in the same slot", async () => {
		await act(async () => useSessionStore.setState({ isStreaming: true }));
		await render({ stoppable: true });
		const send = button();
		expect(send.getAttribute("aria-label")).toBe(translate("input.send"));

		await render({ stoppable: true, editingQueued: true });
		expect(button()).toBe(send);
		expect(send.getAttribute("aria-label")).toBe(translate("composerQueue.editSave"));
		expect(send.querySelector("svg")?.getAttribute("class")).toContain("lucide-check");
	});
});
