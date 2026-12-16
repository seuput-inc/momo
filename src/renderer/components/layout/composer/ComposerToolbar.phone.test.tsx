/**
 * The toolbar on a phone: one row under the full-width field, every control inside the box (+, the Run chip, the model
 * chip, the context ring, the one Send/Stop button) and no ⋯ fold toggle; Thinking lives in the model picker and
 * Delegation in the Run sheet. The idle, empty button is the mic while dictation is on (1 tap). A long press on
 * Send while a turn runs stops it and keeps the draft (touch has no Esc); every touch control keeps focus
 * in the field (a cancelled `mousedown`). The layout itself (grid, 44 px reach) is
 * measured in e2e/mobile-composer.e2e.ts.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type * as ShellMode from "../../../hooks/use-shell-mode";
import { I18nProvider, translate } from "../../../lib/i18n";
import { useAccountsStore } from "../../../stores/accounts";
import { useModelStore } from "../../../stores/model";
import { useOrchestrationStore } from "../../../stores/orchestration";
import { useSessionStore } from "../../../stores/session";
import { useSettingsStore } from "../../../stores/settings";
import { useTabsStore } from "../../../stores/tabs";
import { useUiStore } from "../../../stores/ui";
import type { ComposerToolbarProps } from "./ComposerToolbar";

vi.mock("../../../hooks/use-shell-mode", async importOriginal => ({
	...(await importOriginal<typeof ShellMode>()),
	useShellMode: () => "phone",
	useShellInput: () => "touch",
}));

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
Object.defineProperty(window, "innerHeight", { configurable: true, value: 844 });
const events = new Proxy({}, { get: () => vi.fn(() => () => {}) });
const ok = (data: unknown) => ({ type: "response", command: "x", success: true, data });
const baseOmp = {
	rpc: {
		getJobs: vi.fn(async () => ok({ rows: [] })),
		getSettings: vi.fn(async () => ok({ values: {} })),
		getDelegation: vi.fn(async () => ok({ mode: "default" })),
	},
	prefs: { get: vi.fn(async () => undefined), set: vi.fn(async () => {}) },
	events,
};
Reflect.set(window, "omp", baseOmp);

const { createRoot } = await import("react-dom/client");
const { ComposerToolbar } = await import("./ComposerToolbar");

let container: HTMLElement;
let root: Root;

const baseProps: ComposerToolbarProps = {
	routeReady: true,
	touchInput: true,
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
	hasDraft: false,
	sendDisabled: true,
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

const q = (selector: string) => container.querySelector(selector) as unknown as HTMLElement | null;
const slot = (name: string) => q(`[data-slot="${name}"]`) as unknown as HTMLElement;

afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
	container = undefined as never;
	document.body.innerHTML = "";
	document.documentElement.removeAttribute("data-kb");
	Reflect.set(window, "omp", baseOmp);
	// Opening the Run sheet can leave both registries loaded even without an accounts API.
	useAccountsStore.getState().reset();
	useOrchestrationStore.getState().reset();
	useSessionStore.getState().reset();
	useModelStore.getState().reset();
	useSettingsStore.setState({ sttEnabled: false, approvalMode: "yolo" });
	useTabsStore.getState().reset();
	useUiStore.setState({ modelPickerOpen: false, modesOpen: false, runSettingsOpen: false });
});

async function cancelsMouseDown(element: Element | null): Promise<boolean> {
	const down = new Event("mousedown", { bubbles: true, cancelable: true });
	await act(async () => element?.dispatchEvent(down));
	return (down as unknown as { defaultPrevented: boolean }).defaultPrevented;
}

describe("phone toolbar", () => {
	it("shows a mic in the empty Send slot while dictation is on, and Send once there is a draft", async () => {
		useSettingsStore.setState({ sttEnabled: true });
		const onMic = vi.fn();
		await render({ onMic });
		const mic = slot("send").querySelector(".omp-composer-mic") as unknown as HTMLElement;
		expect(mic).not.toBeNull();
		expect(mic.getAttribute("aria-label")).toBe(translate("voice.mic.start"));
		expect(slot("send").querySelector("[data-send-lane], .omp-composer-action:not(.omp-composer-mic)")).toBeNull();
		await act(async () => mic.click());
		expect(onMic).toHaveBeenCalledTimes(1);

		await render({ hasDraft: true, sendDisabled: false, onMic });
		expect(slot("send").querySelector(".omp-composer-mic")).toBeNull();
		expect(slot("send").querySelector(`[aria-label="${translate("input.send")}"]`)).not.toBeNull();
	});

	it("holding the Send slot's mic: its release ends the take, and the click it makes on Stop and send never sends", async () => {
		useSettingsStore.setState({ sttEnabled: true });
		const onMicDown = vi.fn();
		const onMicUp = vi.fn();
		const onStopAndSend = vi.fn();
		await render({ onMicDown, onMicUp, onStopAndSend });
		const press = (type: string) => {
			const button = slot("send").querySelector("button") as unknown as HTMLElement;
			return act(async () =>
				button.dispatchEvent(Object.assign(new Event(type, { bubbles: true }), { button: 0, pointerId: 1 })),
			);
		};
		await press("pointerdown");
		expect(onMicDown).toHaveBeenCalledTimes(1);
		const held = slot("send").querySelector("button");
		// While the mic opens the slot is already Stop and send, the same button under the finger: the mousedown that
		// follows the press is still cancelled, so the field keeps focus (a disabled Send there took it).
		await render({ onMicDown, onMicUp, onStopAndSend, dictationPhase: "starting" });
		expect(slot("send").querySelector("button")).toBe(held);
		expect(held?.hasAttribute("data-dictation-send")).toBe(true);
		const mousedown = new Event("mousedown", { bubbles: true, cancelable: true });
		await act(async () => held?.dispatchEvent(mousedown));
		expect(mousedown.defaultPrevented).toBe(true);
		await render({ onMicDown, onMicUp, onStopAndSend, dictationPhase: "recording" });
		expect(slot("send").querySelector("button[data-dictation-send]")).toBe(held);
		await press("pointerup");
		expect(onMicUp).toHaveBeenCalledTimes(1);
		await act(async () => (slot("send").querySelector("button") as unknown as HTMLElement).click());
		expect(onStopAndSend).not.toHaveBeenCalled();
		// A tap of its own sends.
		await act(async () => (slot("send").querySelector("button") as unknown as HTMLElement).click());
		expect(onStopAndSend).toHaveBeenCalledTimes(1);
	});

	it("keeps the empty Send slot a disabled Send when dictation is off", async () => {
		await render();
		expect(slot("send").querySelector(".omp-composer-mic")).toBeNull();
		expect(slot("send").querySelector("button")?.hasAttribute("disabled")).toBe(true);
	});

	it("keeps focus in the field: +, Send, Stop and the mic cancel their mousedown", async () => {
		useSettingsStore.setState({ sttEnabled: true });
		useSessionStore.setState({ isStreaming: true });
		await render({ stoppable: true, hasDraft: true, sendDisabled: false });
		expect(await cancelsMouseDown(q(".omp-composer-scroll > :first-child, [aria-haspopup='menu']"))).toBe(true);
		expect(await cancelsMouseDown(slot("send").querySelector("button"))).toBe(true);
		// Empty draft: the button is Stop and the mic moves into the row.
		await render({ stoppable: true, hasDraft: false, sendDisabled: true });
		const stop = slot("send").querySelector("button");
		expect(stop?.getAttribute("aria-label")).toBe(translate("input.abort"));
		expect(await cancelsMouseDown(stop)).toBe(true);
		const mic = q(".omp-composer-scroll .omp-composer-mic");
		expect(mic).not.toBeNull();
		expect(await cancelsMouseDown(mic)).toBe(true);
		// Never on pointerdown: WebKit would drop the click that follows.
		const pointer = new Event("pointerdown", { bubbles: true, cancelable: true });
		await act(async () => slot("send").querySelector("button")?.dispatchEvent(pointer));
		expect((pointer as unknown as { defaultPrevented: boolean }).defaultPrevented).toBe(false);
	});

	it("stops a running turn from a long press on Send, keeping the field focused and the draft unsent", async () => {
		const onStop = vi.fn();
		const onSend = vi.fn();
		useSessionStore.setState({ isStreaming: true });
		await render({ stoppable: true, hasDraft: true, sendDisabled: false, onStop, onSend });
		const send = slot("send").querySelector("button") as unknown as HTMLElement;
		expect(send.getAttribute("aria-label")).toBe(translate("input.send"));
		expect(send.querySelector("[data-send-stop-hint]")).not.toBeNull();
		// The shell turns a long press into `contextmenu` (lib/long-press-menu.ts).
		await act(async () => send.dispatchEvent(new Event("contextmenu", { bubbles: true, cancelable: true })));
		const sheet = document.querySelector("[data-action-sheet]");
		expect(sheet).not.toBeNull();
		expect(await cancelsMouseDown(sheet)).toBe(true);
		const stop = document.querySelector("[data-action-sheet] [data-menu-item]") as unknown as HTMLElement;
		expect(stop.textContent).toContain(translate("input.abort"));
		await act(async () => stop.click());
		expect(onStop).toHaveBeenCalledTimes(1);
		expect(onSend).not.toHaveBeenCalled();
		expect(document.querySelector("[data-action-sheet]")).toBeNull();
	});

	const plus = () => q("[aria-haspopup='menu']") as unknown as HTMLElement;
	const menuItems = () =>
		Array.from(document.querySelectorAll("[role='menu'] [data-menu-item]")).map(item => item.textContent ?? "");

	it("never puts the run settings in the + sheet, even with the keyboard up", async () => {
		document.documentElement.setAttribute("data-kb", "open");
		await render();
		await act(async () => plus().click());
		expect(menuItems().some(label => label.includes(translate("input.runSettings.approval")))).toBe(false);
		expect(menuItems().some(label => label.includes(translate("input.model")))).toBe(false);
	});

	it("shows every run control in the box's one row: Run chip, model chip, context ring, no ⋯ toggle", async () => {
		await render();
		expect(q("[data-run-settings-trigger]")).not.toBeNull();
		expect(q("[data-model-chip]")).not.toBeNull();
		const ring = q(".omp-context-usage-trigger");
		expect(ring).not.toBeNull();
		expect(ring?.closest(".omp-composer-send-cluster")).not.toBeNull();
		expect(ring?.getAttribute("data-context-ring")).toBe("unknown");
		await act(async () =>
			useSessionStore.setState({ contextUsage: { contextWindow: 200_000, percent: 30, tokens: 60_000 } }),
		);
		expect(q(".omp-context-usage-trigger")).toBe(ring);
		// A ring, no percentage text; the reading is its name.
		expect(ring?.textContent).toBe("");
		expect(ring?.getAttribute("aria-label")).toBe(
			translate("contextUsage.ring", { percent: 30, used: "60.0k", window: "200.0k" }),
		);
		expect(await cancelsMouseDown(ring)).toBe(true);
		expect(q("[data-run-more]")).toBeNull();
	});

	it("draws no Thinking or Delegation icon beside the Run chip: delegation is in its sheet, thinking in the model chip", async () => {
		useSessionStore.setState({ status: "ready" });
		useModelStore.setState({
			model: { provider: "acme", id: "m", name: "Model" } as never,
			availableThinkingLevels: ["low", "medium", "high"],
			thinkingLevel: "medium",
			thinkingConfigured: "medium",
		});
		const omp = Reflect.get(window, "omp") as unknown as {
			rpc: { getDelegation: { mockResolvedValue(value: unknown): void } };
		};
		omp.rpc.getDelegation.mockResolvedValue(ok({ mode: "assisted" }));
		await render();
		await act(async () => {});
		expect(q(".lucide-brain")).toBeNull();
		expect(q(".lucide-network")).toBeNull();
		const run = q("[data-run-settings-trigger]");
		expect(run?.getAttribute("aria-label")).toContain(translate("input.delegation.mode.assisted"));
		expect(run?.textContent).toBe("");
		expect(run?.querySelectorAll("svg")).toHaveLength(1);
		expect(run?.getAttribute("aria-label")).not.toContain(translate("input.thinking.name.medium"));
		expect(q("[data-model-chip]")?.textContent).toContain(translate("input.thinking.name.medium"));
		await act(async () => run?.click());
		expect(document.querySelector("[data-delegation-option]")).not.toBeNull();
		expect(document.querySelector("[data-composer-modes-section]")).toBeNull();
		expect(document.querySelector("[data-thinking-level]")).toBeNull();
		expect(q("[data-model-chip] [data-provider-mark]")).not.toBeNull();
	});

	const neon = { id: "gemini-4-neon", name: "Gemini 4 Neon", provider: "google" };
	const sonnet = { id: "claude-sonnet-5-5", name: "Claude Sonnet 5.5", provider: "anthropic" };
	it("keeps Auto on the phone chip after effort resolution and follows a manual pick", async () => {
		useModelStore.setState({
			model: sonnet,
			availableThinkingLevels: ["low", "high"],
			thinkingConfigured: "auto",
			thinkingLevel: "high",
			thinkingAutoResolved: "high",
		});
		await render();
		const effort = () => q("[data-model-chip] .omp-composer-effort")?.textContent;
		expect(effort()).toBe(`· ${translate("input.thinking.name.auto")}`);
		await act(async () => useModelStore.setState({ thinkingConfigured: "low" }));
		expect(effort()).toBe(`· ${translate("input.thinking.name.low")}`);
	});

	it.each([
		{ model: sonnet, route: "anthropic", label: "Sonnet 5.5", mark: "anthropic" },
		{ model: sonnet, route: "anthropic-api-key-2", label: "Sonnet 5.5", mark: "anthropic" },
		{ model: neon, route: "google", label: "4 Neon", mark: "gemini" },
		{ model: neon, route: null, label: "4 Neon", mark: "antigravity" },
		{ model: sonnet, route: null, label: sonnet.name, mark: "antigravity" },
	])(
		"shortens only the matching family for cached $model.name on $mark ($route)",
		async ({ model, route, label, mark }) => {
			const account = {
				id: "acct",
				kind: route ? "omp" : "provider_cli",
				backend: route ? { kind: "omp" } : { kind: "provider_cli", provider: "antigravity" },
				label: route ? "OMP" : "Antigravity CLI",
				enabled: true,
				identity: {},
				storage: route ? { kind: "omp_profile", isolated: false } : { kind: "managed_cli_home", isolated: true },
				customBaseUrl: null,
				cachedModels: [route ? { ...model, provider: "omp", subProvider: route } : model],
				status: { state: "ready" },
				createdAtMs: 1,
				updatedAtMs: 1,
				lastVerifiedAtMs: 1,
			};
			Reflect.set(window, "omp", {
				...baseOmp,
				accounts: { list: vi.fn(async () => ({ accounts: [account], revision: 1 })) },
				orchestration: {
					get: vi.fn(async () => ({ config: useOrchestrationStore.getState().config, revision: 1 })),
				},
			});
			await render();
			const chip = q("button[data-model-chip]");
			expect(chip?.querySelector(".omp-composer-model-label")?.textContent).toBe(label);
			expect(Boolean(chip?.querySelector("[data-omp-badge]"))).toBe(Boolean(route));
			expect(chip?.querySelector("[data-provider-mark]")?.getAttribute("data-provider-mark")).toBe(mark);
			expect(chip?.getAttribute("title")).toBe(model.name);
			expect(chip?.querySelector(".sr-only")?.textContent).toContain(model.name);
		},
	);

	it.each([
		{ provider: "google", mark: "gemini", name: neon.name },
		{ provider: "google-antigravity", mark: "antigravity", name: neon.name },
		{ provider: "antigravity", mark: "antigravity", name: undefined },
	])("shortens a remote $provider model on a phone", async ({ provider, mark, name }) => {
		Reflect.set(window, "omp", { ...baseOmp, accounts: {} });
		useTabsStore.setState({
			activeTabId: "pane",
			tabs: [{ id: "pane", cwd: "", kind: "chat", status: "ready", unreadDone: false, device: "desktop" }],
		});
		useModelStore.setState({ model: { id: neon.id, provider, name } });
		await render();
		expect(q("[data-model-chip] [data-provider-mark]")?.getAttribute("data-provider-mark")).toBe(mark);
		expect(q("[data-model-chip] .omp-composer-model-label")?.textContent).toBe("4 Neon");
		expect(q("[data-model-chip]")?.getAttribute("title")).toBe(name ?? neon.id);
		expect(q("[data-model-chip] .sr-only")?.textContent).toContain(name ?? neon.id);
	});

	it("keeps the + sheet from taking focus (its overlay cancels mousedown too)", async () => {
		await render();
		await act(async () => plus().click());
		expect(await cancelsMouseDown(document.querySelector("[data-action-sheet]"))).toBe(true);
	});
});
