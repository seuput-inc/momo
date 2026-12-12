/**
 * The model picker's speed toggles: a Zap for Fast and a Gauge for Ultrafast only where the active model offers that
 * tier (no fake modes), the tier that is on pressed, each press one store command whose receipt is applied (a press on
 * the tier that is on is Standard), and the names in both UI languages.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { RpcCommand, RpcResponse } from "../../../../shared/rpc-types";
import { I18nProvider, loadLocale, setLanguageOverride, translate } from "../../../lib/i18n";
import { speedModeOf, speedModeOptions, useModelStore } from "../../../stores/model";
import { useToastStore } from "../../../stores/toast";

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

const ok = (command: string, data: unknown): RpcResponse => ({ type: "response", command, success: true, data });
const command = vi.fn(async (cmd: RpcCommand): Promise<RpcResponse> => {
	if (cmd.type === "set_ultrafast_mode") return ok(cmd.type, { enabled: true, active: true, ultrafast: true });
	if (cmd.type === "set_fast_mode") return ok(cmd.type, { enabled: cmd.enabled, active: cmd.enabled });
	throw new Error(`unexpected ${cmd.type}`);
});
Object.assign(window as unknown as Record<string, unknown>, {
	omp: { rpc: { command }, prefs: { get: vi.fn(async () => undefined), set: vi.fn(async () => {}) } },
});

const { createRoot } = await import("react-dom/client");
const { SpeedModeField } = await import("./ThinkingControl");

let container: HTMLElement | undefined;
let root: Root | undefined;

async function mount(): Promise<HTMLElement> {
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root?.render(
			<I18nProvider>
				<SpeedModeField />
			</I18nProvider>,
		);
	});
	return container;
}

const options = (host: HTMLElement) =>
	Array.from(host.querySelectorAll("[data-speed-option]"), node => ({
		value: node.getAttribute("data-speed-option"),
		name: node.getAttribute("aria-label"),
		pressed: node.getAttribute("aria-pressed") === "true",
	}));

afterEach(async () => {
	await act(async () => root?.unmount());
	root = undefined;
	container?.remove();
	container = undefined;
	setLanguageOverride(null);
	useModelStore.getState().reset();
	command.mockClear();
});

describe("speed tiers", () => {
	it("offers only the tiers the model has, Standard first", () => {
		expect(speedModeOptions({ fastModeSupported: false, ultrafastSupported: false })).toEqual(["standard"]);
		expect(speedModeOptions({ fastModeSupported: true, ultrafastSupported: false })).toEqual(["standard", "fast"]);
		expect(speedModeOptions({ fastModeSupported: true, ultrafastSupported: true })).toEqual([
			"standard",
			"fast",
			"ultrafast",
		]);
		expect(speedModeOf({ fastModeEnabled: true, ultrafastEnabled: true })).toBe("ultrafast");
		expect(speedModeOf({ fastModeEnabled: true, ultrafastEnabled: false })).toBe("fast");
		expect(speedModeOf({ fastModeEnabled: false, ultrafastEnabled: false })).toBe("standard");
	});
});

describe("SpeedModeField", () => {
	it("renders nothing on a model without a faster tier", async () => {
		useModelStore.setState({ fastModeSupported: false, ultrafastSupported: false });
		const host = await mount();
		expect(host.querySelector("[data-speed-mode]")).toBeNull();
	});

	it.each(["en", "ko"] as const)("names each faster tier in %s and presses the one that is on", async lang => {
		await loadLocale(lang);
		setLanguageOverride(lang);
		useModelStore.setState({
			fastModeSupported: true,
			ultrafastSupported: true,
			fastModeEnabled: true,
			fastModeActive: true,
		});
		const host = await mount();
		const names = { en: ["Fast mode", "Ultrafast"], ko: ["빠른 모드", "초고속"] }[lang];
		expect(options(host)).toEqual([
			{ value: "fast", name: names[0], pressed: true },
			{ value: "ultrafast", name: names[1], pressed: false },
		]);
		// Icons alone: no text beside them, no caption under them.
		expect(host.textContent).toBe("");
		expect(host.querySelector("[data-speed-inactive]")).toBeNull();
	});

	it("hides Ultrafast where only Fast exists (a Claude model)", async () => {
		useModelStore.setState({ fastModeSupported: true, ultrafastSupported: false });
		const host = await mount();
		expect(options(host).map(option => option.value)).toEqual(["fast"]);
	});

	it("sends each pick as its stock command and applies the receipt", async () => {
		useModelStore.setState({ fastModeSupported: true, ultrafastSupported: true });
		const host = await mount();
		const click = async (value: string) =>
			act(async () => (host.querySelector(`[data-speed-option="${value}"]`) as HTMLElement).click());

		await click("fast");
		expect(command).toHaveBeenLastCalledWith({ type: "set_fast_mode", enabled: true }, undefined);
		expect(useModelStore.getState()).toMatchObject({ fastModeEnabled: true, ultrafastEnabled: false });
		expect(host.querySelector("[data-speed-mode]")?.getAttribute("data-speed-mode")).toBe("fast");

		await click("ultrafast");
		expect(command).toHaveBeenLastCalledWith({ type: "set_ultrafast_mode", enabled: true }, undefined);
		expect(useModelStore.getState()).toMatchObject({ fastModeEnabled: true, ultrafastEnabled: true });

		// A press on the tier that is on is Standard: `/fast off`, which clears Ultrafast too.
		await click("ultrafast");
		expect(command).toHaveBeenLastCalledWith({ type: "set_fast_mode", enabled: false }, undefined);
		expect(useModelStore.getState()).toMatchObject({ fastModeEnabled: false, ultrafastEnabled: false });
		expect(command).toHaveBeenCalledTimes(3);
		expect(options(host).map(option => option.pressed)).toEqual([false, false]);
	});

	it.each(["fast", "slow"] as const)(
		"reports a dropped link while selecting %s and keeps the last confirmed mode",
		async mode => {
			command.mockRejectedValueOnce(new Error("The link to the computer dropped"));
			const model = useModelStore.getState();
			await (mode === "slow" ? model.toggleSlowMode() : model.setSpeedMode("fast"));
			expect(useModelStore.getState()).toMatchObject({ fastModeEnabled: false, slowModeEnabled: false });
			expect(useToastStore.getState().toasts.at(-1)).toMatchObject({
				variant: "error",
				detail: "The link to the computer dropped",
			});
		},
	);

	it("says when the chosen tier is not realized on this model", async () => {
		useModelStore.setState({ fastModeSupported: true, fastModeEnabled: true, fastModeActive: false });
		const host = await mount();
		// The toggle stays pressed, so it can be turned off, and its name says the tier is not served here.
		expect(host.querySelector("[data-speed-inactive]")?.getAttribute("aria-label")).toBe(
			`${translate("input.runSettings.fast")} · ${translate("input.runSettings.fastInactive")}`,
		);
		expect(host.querySelector("[data-speed-inactive]")?.getAttribute("aria-pressed")).toBe("true");
	});
});
