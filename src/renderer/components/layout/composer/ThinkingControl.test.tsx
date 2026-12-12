/**
 * Contract tests for the model picker's thinking-level field: it must offer
 * exactly the selectors the active model supports — auto and the model's
 * own ladder, never off (#244) — with the current selector chosen, and a change must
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
	it("shows the latest effort immediately but leaves the running turn unchanged until it stops", async () => {
		installMockOmp();
		useModelStore.setState({
			thinkingLevel: "medium",
			thinkingConfigured: "medium",
			availableThinkingLevels: ["low", "medium", "high"],
		});
		useSessionStore.setState({ isStreaming: true });
		await mount(
			<>
				<ThinkingLevelField />
				<ThinkingName />
			</>,
		);
		await choose("high");
		await choose("medium");
		expect(useModelStore.getState().nextTurn).toBeNull();
		await choose("low");
		await choose("high");
		expect(held()).toBe("high");
		expect(document.querySelector("[data-thinking-name]")?.textContent).toBe(translate("input.thinking.name.high"));
		expect(useModelStore.getState().thinkingConfigured).toBe("medium");
		expect(setThinkingLevelMock).not.toHaveBeenCalled();
		await act(async () => useSessionStore.setState({ isStreaming: false }));
		expect(setThinkingLevelMock).toHaveBeenCalledExactlyOnceWith("high");
		expect(useModelStore.getState().thinkingConfigured).toBe("high");
	});

	it("offers auto and exactly the model-supported ladder, never off, with the current selector chosen", async () => {
		installMockOmp();
		useModelStore.setState({
			thinkingLevel: "medium",
			thinkingConfigured: "medium",
			availableThinkingLevels: ["low", "medium", "high", "xhigh", "max"],
		});
		await mount(<ThinkingLevelField />);

		expect(options()).toEqual(["auto", "low", "medium", "high", "xhigh", "max"]);
		expect(held()).toBe("medium");
		expect(container.textContent).toContain(translate("input.thinking.name.xhigh"));
		// No caption under the row: the label and the level names are the whole field.
		expect(document.querySelector("[data-thinking-level]")?.textContent).toBe(
			[
				translate("input.runSettings.thinking"),
				...options().map(level => translate(`input.thinking.name.${level}`)),
			].join(""),
		);
	});

	it("holds every level it offers and shows a lane saved at off as auto", async () => {
		installMockOmp();
		const levels = ["auto", "minimal", "low", "medium", "high", "xhigh", "max"] as const;
		useModelStore.setState({
			thinkingLevel: "off",
			thinkingConfigured: "off",
			availableThinkingLevels: ["minimal", "low", "medium", "high", "xhigh", "max"],
		});
		await mount(<ThinkingLevelField />);
		expect(options()).not.toContain("off");
		expect(held()).toBe("auto");
		for (const level of levels) {
			await act(async () => useModelStore.setState({ thinkingConfigured: level }));
			expect(held()).toBe(level);
		}
	});

	it("offers a provider CLI model's own ladder and never holds an unset level as off", async () => {
		installMockOmp();
		// An unset Antigravity family uses automatic effort.
		useModelStore.setState({
			nativeBackend: true,
			thinkingLevel: undefined,
			thinkingConfigured: undefined,
			availableThinkingLevels: ["low", "medium", "high", "xhigh"],
		});
		await mount(<ThinkingLevelField />);

		expect(options()).toEqual(["auto", "low", "medium", "high", "xhigh"]);
		expect(held()).toBe("auto");

		await choose("high");
		await flush();
		expect(setThinkingLevelMock).toHaveBeenCalledWith("high");
		expect(held()).toBe("high");

		await choose("xhigh");
		await flush();
	});

	it.each([true, false])("omits auto on a single fixed level (standalone %s)", async nativeBackend => {
		installMockOmp();
		useModelStore.setState({
			nativeBackend,
			thinkingConfigured: undefined,
			thinkingLevel: undefined,
			availableThinkingLevels: ["low"],
		});
		await mount(<ThinkingLevelField />);
		expect(options()).toEqual(["low"]);
		// A lane read as off holds its one level; an unset provider CLI lane holds none.
		expect(held()).toBe(nativeBackend ? undefined : "low");
	});

	it("keeps xhigh, max, ultra and persistent apart on a Codex model that reports all four and sends each as itself", async () => {
		installMockOmp();
		// Codex app-server `model/list` for gpt-6.3-astra.
		useModelStore.setState({
			nativeBackend: true,
			thinkingLevel: undefined,
			thinkingConfigured: undefined,
			availableThinkingLevels: ["low", "medium", "high", "xhigh", "max", "ultra", "persistent"],
		});
		await mount(<ThinkingLevelField />);

		expect(options()).toEqual(["auto", "low", "medium", "high", "xhigh", "max", "ultra", "persistent"]);
		const labels = ["xhigh", "max", "ultra", "persistent"].map(
			level => field()?.querySelector(`[data-thinking-option="${level}"]`)?.textContent,
		);
		expect(labels).toEqual(["XHigh", "Max", "Ultra", "Persistent"]);
		for (const level of ["xhigh", "max", "ultra", "persistent"]) {
			await choose(level);
			await flush();
			expect(setThinkingLevelMock).toHaveBeenLastCalledWith(level);
			expect(held()).toBe(level);
		}
		expect(setThinkingLevelMock.mock.calls.map(([level]) => level)).toEqual(["xhigh", "max", "ultra", "persistent"]);
	});

	it("never offers off on a provider CLI model that lists it, and shows a lane held at off as auto", async () => {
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

		expect(options()).toEqual(["auto", "low", "high"]);
		expect(held()).toBe("auto");
		expect(name()).toBe(translate("input.thinking.name.auto"));

		await act(async () => useModelStore.setState({ thinkingLevel: "off", thinkingConfigured: "off" }));
		expect(options()).toEqual(["auto", "low", "high"]);
		expect(held()).toBe("auto");
		expect(document.querySelector("[data-thinking-level]")?.textContent).not.toContain(
			translate("input.thinking.name.off"),
		);
		// The stand-in still picks: a tap on the held Auto moves the lane off Off.
		await choose("auto");
		await flush();
		expect(setThinkingLevelMock).toHaveBeenLastCalledWith("auto");
		expect(useModelStore.getState().thinkingConfigured).toBe("auto");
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
		expect(radios.map(radio => radio.textContent)).toEqual(["Auto", "Low", "Medium", "High"]);
		expect(radios.map(radio => (radio as unknown as Element).getAttribute("aria-checked"))).toEqual([
			"false",
			"false",
			"true",
			"false",
		]);

		// One tab stop: the chosen one. A click sends the explicit value; ArrowRight moves to the next.
		await act(async () => (radios[3] as unknown as { click(): void }).click());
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
