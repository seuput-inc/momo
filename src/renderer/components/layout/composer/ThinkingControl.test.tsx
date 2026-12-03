/**
 * Contract tests for the model picker's thinking-level field: it must offer
 * exactly the selectors the active model supports — off, auto, and the
 * model's own ladder — with the current selector chosen, and a change must
 * send that explicit value (never an unspecified "next" one). The receipt is
 * authoritative, but only for the tab that asked. Unsupported models get an
 * honest note instead of a dead control.
 * Rendered with react-dom/client into a linkedom document.
 */

import { parseHTML } from "linkedom";
import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, type Mock, vi } from "vitest";
import type { RpcResponse } from "../../../../shared/rpc-types";
import { I18nProvider, translate } from "../../../lib/i18n";
import { useModelStore } from "../../../stores/model";
import { useSessionStore } from "../../../stores/session";
import { useTabsStore } from "../../../stores/tabs";
import { ThinkingLevelField, useThinkingName } from "./ThinkingControl";

/** The model chip's level name. */
function ThinkingName() {
	return <span data-thinking-name>{useThinkingName()}</span>;
}

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");

const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;
globals.requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);

interface TestElement {
	textContent: string | null;
	value: string;
	remove: () => void;
	appendChild: (child: TestElement) => void;
	querySelectorAll: (selector: string) => TestElement[];
}

let setThinkingLevelMock: Mock<(level: string) => Promise<RpcResponse>>;

function installMockOmp(): void {
	setThinkingLevelMock = vi.fn(
		async level =>
			({
				type: "response",
				command: "set_thinking_level",
				success: true,
				data: { thinkingLevel: level === "auto" ? "medium" : level, thinkingConfigured: level },
			}) as RpcResponse,
	);
	const ompWindow = window as unknown as { omp: { rpc: { setThinkingLevel: typeof setThinkingLevelMock } } };
	ompWindow.omp = { rpc: { setThinkingLevel: setThinkingLevelMock } };
}

let container: TestElement;
let root: Root;

async function flush(): Promise<void> {
	await act(async () => {
		const { promise, resolve } = Promise.withResolvers<void>();
		setTimeout(resolve, 0);
		await promise;
	});
}

async function mount(element: ReactElement): Promise<void> {
	container = document.createElement("div") as unknown as TestElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root.render(<I18nProvider>{element}</I18nProvider>);
	});
	await flush();
}

function field(): Element | null {
	return document.querySelector("[data-thinking-level] [role=radiogroup]") as unknown as Element | null;
}

function options(): string[] {
	return Array.from(field()?.querySelectorAll("[data-thinking-option]") ?? []).map(
		option => option.getAttribute("data-thinking-option") ?? "",
	);
}

/** The held option's value (the one radio that is checked). */
function held(): string | null | undefined {
	return field()?.querySelector("[aria-checked=true]")?.getAttribute("data-thinking-option");
}

/** The caption under the row: the held level's description. */
function caption(): string | null | undefined {
	return document.querySelector("[data-thinking-caption]")?.textContent;
}

/** Tap one segment of the row. */
async function choose(value: string): Promise<void> {
	const option = field()?.querySelector(`[data-thinking-option="${value}"]`) as unknown as {
		click(): void;
	} | null;
	if (!option) throw new Error("thinking level field missing");
	await act(async () => option.click());
}

afterEach(async () => {
	if (root) {
		await act(async () => {
			root.unmount();
		});
	}
	container?.remove();
	document.body.innerHTML = "";
	useModelStore.getState().reset();
	useSessionStore.getState().reset();
	useTabsStore.getState().reset();
});

describe("ThinkingLevelField", () => {
	it("offers off, auto, and exactly the model-supported ladder with the current selector chosen", async () => {
		installMockOmp();
		useModelStore.setState({
			thinkingLevel: "medium",
			thinkingConfigured: "medium",
			availableThinkingLevels: ["low", "medium", "high", "xhigh", "max"],
		});
		await mount(<ThinkingLevelField />);

		expect(options()).toEqual(["off", "auto", "low", "medium", "high", "xhigh", "max"]);
		expect(held()).toBe("medium");
		expect(container.textContent).toContain(translate("input.thinking.name.xhigh"));
		expect(caption()).toBe(translate("input.thinking.level.medium"));
	});

	it("captions every held level with its own description", async () => {
		installMockOmp();
		const levels = ["off", "auto", "minimal", "low", "medium", "high", "xhigh", "max"] as const;
		useModelStore.setState({
			thinkingLevel: "off",
			thinkingConfigured: "off",
			availableThinkingLevels: ["minimal", "low", "medium", "high", "xhigh", "max"],
		});
		await mount(<ThinkingLevelField />);
		for (const level of levels) {
			await act(async () => useModelStore.setState({ thinkingConfigured: level }));
			expect(held()).toBe(level);
			expect(caption()).toBe(translate(`input.thinking.level.${level}`));
		}
		expect(new Set(levels.map(level => translate(`input.thinking.level.${level}`))).size).toBe(levels.length);
	});

	it("offers a provider CLI model's own ladder and never captions an unset level as off", async () => {
		installMockOmp();
		// An Antigravity family row: four efforts, none picked yet (its CLI's default applies).
		useModelStore.setState({
			nativeBackend: true,
			thinkingLevel: undefined,
			thinkingConfigured: undefined,
			availableThinkingLevels: ["low", "medium", "high", "xhigh"],
		});
		await mount(<ThinkingLevelField />);

		expect(options()).toEqual(["low", "medium", "high", "xhigh"]);
		expect(held()).toBeUndefined();
		expect(caption()).toBe(translate("input.thinking.level.default"));
		expect(caption()).not.toBe(translate("input.thinking.level.off"));

		await choose("high");
		await flush();
		expect(setThinkingLevelMock).toHaveBeenCalledWith("high");
		expect(held()).toBe("high");
		expect(caption()).toBe(translate("input.thinking.level.high"));

		await choose("xhigh");
		await flush();
		expect(caption()).toBe(translate("input.thinking.level.xhigh"));
	});

	it("keeps xhigh, max and ultra apart on a Codex model that reports all three and sends each as itself", async () => {
		installMockOmp();
		// Codex app-server `model/list` for gpt-6.2-sol.
		useModelStore.setState({
			nativeBackend: true,
			thinkingLevel: undefined,
			thinkingConfigured: undefined,
			availableThinkingLevels: ["low", "medium", "high", "xhigh", "max", "ultra"],
		});
		await mount(<ThinkingLevelField />);

		expect(options()).toEqual(["low", "medium", "high", "xhigh", "max", "ultra"]);
		const labels = ["xhigh", "max", "ultra"].map(
			level => field()?.querySelector(`[data-thinking-option="${level}"]`)?.textContent,
		);
		expect(labels).toEqual(["XHigh", "Max", "Ultra"]);
		for (const level of ["xhigh", "max", "ultra"]) {
			await choose(level);
			await flush();
			expect(setThinkingLevelMock).toHaveBeenLastCalledWith(level);
			expect(held()).toBe(level);
			expect(caption()).toBe(translate(`input.thinking.level.${level}`));
		}
		expect(setThinkingLevelMock.mock.calls.map(([level]) => level)).toEqual(["xhigh", "max", "ultra"]);
	});

	it("keeps an unset level apart from off on a provider CLI model that lists off", async () => {
		installMockOmp();
		useModelStore.setState({
			nativeBackend: true,
			thinkingLevel: undefined,
			thinkingConfigured: undefined,
			availableThinkingLevels: ["off", "low", "high"],
		});
		await mount(
			<>
				<ThinkingLevelField />
				<ThinkingName />
			</>,
		);
		const name = () => document.querySelector("[data-thinking-name]")?.textContent;

		expect(options()).toEqual(["off", "low", "high"]);
		expect(held()).toBeUndefined();
		expect(caption()).toBe(translate("input.thinking.level.default"));
		expect(name()).toBe(translate("input.thinking.name.default"));

		await choose("off");
		await flush();
		expect(setThinkingLevelMock).toHaveBeenCalledWith("off");
		expect(held()).toBe("off");
		expect(caption()).toBe(translate("input.thinking.level.off"));
		expect(name()).toBe(translate("input.thinking.name.off"));
	});

	it("sends the explicitly picked value and applies the authoritative receipt", async () => {
		installMockOmp();
		useModelStore.setState({
			thinkingLevel: "medium",
			thinkingConfigured: "medium",
			availableThinkingLevels: ["low", "medium", "high"],
		});
		await mount(<ThinkingLevelField />);

		await choose("high");
		await flush();

		expect(setThinkingLevelMock).toHaveBeenCalledWith("high");
		expect(useModelStore.getState().thinkingConfigured).toBe("high");
		expect(useModelStore.getState().thinkingLevel).toBe("high");
	});

	it("renders the same choices as one radio row (the model picker's effort row) with arrows moving the choice", async () => {
		installMockOmp();
		useModelStore.setState({
			thinkingLevel: "medium",
			thinkingConfigured: "medium",
			availableThinkingLevels: ["low", "medium", "high"],
		});
		await mount(<ThinkingLevelField />);

		const radios = Array.from(document.querySelectorAll("[role=radio]")) as unknown as TestElement[];
		expect(radios.map(radio => radio.textContent)).toEqual(["Off", "Auto", "Low", "Medium", "High"]);
		expect(radios.map(radio => (radio as unknown as Element).getAttribute("aria-checked"))).toEqual([
			"false",
			"false",
			"false",
			"true",
			"false",
		]);
		expect(container.textContent).toContain(translate("input.thinking.level.medium"));

		// One tab stop: the chosen one. A click sends the explicit value; ArrowRight moves to the next.
		await act(async () => (radios[4] as unknown as { click(): void }).click());
		await flush();
		expect(setThinkingLevelMock).toHaveBeenCalledWith("high");
		expect(useModelStore.getState().thinkingConfigured).toBe("high");
		const group = document.querySelector("[role=radiogroup]") as unknown as Element;
		const arrow = new Event("keydown", { bubbles: true, cancelable: true });
		Object.defineProperty(arrow, "key", { value: "ArrowLeft" });
		await act(async () => group.dispatchEvent(arrow));
		await flush();
		expect(setThinkingLevelMock).toHaveBeenLastCalledWith("medium");
	});

	it("shows the effective clamped level returned by the sidecar", async () => {
		installMockOmp();
		setThinkingLevelMock.mockResolvedValue({
			type: "response",
			command: "set_thinking_level",
			success: true,
			data: { thinkingLevel: "high", thinkingConfigured: "high" },
		});
		useModelStore.setState({
			thinkingLevel: "medium",
			thinkingConfigured: "medium",
			availableThinkingLevels: ["low", "medium", "high", "xhigh", "max"],
		});
		await mount(<ThinkingLevelField />);

		await choose("max");
		await flush();

		expect(setThinkingLevelMock).toHaveBeenCalledWith("max");
		expect(useModelStore.getState().thinkingConfigured).toBe("high");
		expect(useModelStore.getState().thinkingLevel).toBe("high");
	});

	it("does not apply a late receipt to a different tab", async () => {
		installMockOmp();
		const receipt = Promise.withResolvers<RpcResponse>();
		setThinkingLevelMock.mockReturnValue(receipt.promise);
		useTabsStore.setState({
			tabs: [
				{ id: "t0", cwd: "/one", status: "ready", kind: "agent", unreadDone: false },
				{ id: "t1", cwd: "/two", status: "ready", kind: "agent", unreadDone: false },
			],
			activeTabId: "t0",
			bundles: new Map(),
		});
		useSessionStore.setState({ sessionId: "session-one" });
		useModelStore.setState({
			thinkingLevel: "medium",
			thinkingConfigured: "medium",
			availableThinkingLevels: ["medium", "high"],
		});
		await mount(<ThinkingLevelField />);

		await choose("high");

		await act(async () => {
			useTabsStore.setState({ activeTabId: "t1" });
			useSessionStore.setState({ sessionId: "session-two" });
			useModelStore.setState({ thinkingLevel: "low", thinkingConfigured: "low" });
			receipt.resolve({
				type: "response",
				command: "set_thinking_level",
				success: true,
				data: { thinkingLevel: "high", thinkingConfigured: "high" },
			});
		});
		await flush();

		expect(useModelStore.getState().thinkingConfigured).toBe("low");
		expect(useModelStore.getState().thinkingLevel).toBe("low");
	});

	it("offers auto as a first-class selector", async () => {
		installMockOmp();
		useModelStore.setState({
			thinkingLevel: "high",
			thinkingConfigured: "high",
			availableThinkingLevels: ["low", "medium", "high"],
		});
		await mount(<ThinkingLevelField />);

		await choose("auto");
		await flush();

		expect(setThinkingLevelMock).toHaveBeenCalledWith("auto");
		expect(useModelStore.getState().thinkingConfigured).toBe("auto");
		expect(useModelStore.getState().thinkingLevel).toBe("medium");
	});

	it("shows an honest note instead of a control when the model does not reason", async () => {
		installMockOmp();
		useModelStore.setState({ thinkingLevel: undefined, thinkingConfigured: undefined, availableThinkingLevels: [] });
		await mount(<ThinkingLevelField />);

		expect(field()).toBeNull();
		expect(container.textContent).toContain("doesn't support reasoning");
	});
});
