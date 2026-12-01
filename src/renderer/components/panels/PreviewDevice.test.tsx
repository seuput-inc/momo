import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { PreviewDevice, PreviewDeviceRequest } from "../../../shared/preview";
import { I18nProvider } from "../../lib/i18n";
import { PreviewDeviceScreen } from "./PreviewDevice";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
Object.assign(globals, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });
globals.requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);

let root: Root | undefined;

/** The core's `preview:device`: a stream whose first answer is a picture of `width` x `height`, then nothing new. */
function deviceApi(width = 1080, height = 2400) {
	let answered = false;
	const device = vi.fn(async (request: PreviewDeviceRequest): Promise<unknown> => {
		if (request.action === "streamStart") return { stream: 5, mode: "frames" };
		if (request.action === "streamNext") {
			if (answered) return new Promise(() => undefined);
			answered = true;
			return {
				seq: 1,
				frame: { png: "iVBORw0K", width, height, orientation: width > height ? "landscape" : "portrait" },
			};
		}
		return null;
	});
	Object.assign(window, { omp: { preview: { device } } });
	return device;
}

async function mount(device: PreviewDevice) {
	const container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container as unknown as globalThis.Element);
	const created = root;
	await act(async () =>
		created.render(
			<I18nProvider>
				<PreviewDeviceScreen active device={device} onClose={() => {}} />
			</I18nProvider>,
		),
	);
	await act(async () => {
		for (let i = 0; i < 10; i++) await Promise.resolve();
	});
}

function props<T>(element: unknown): T {
	const record = element as Record<string, unknown>;
	const key = Object.getOwnPropertyNames(record).find(name => name.startsWith("__reactProps$"));
	return record[key ?? ""] as T;
}

afterEach(async () => {
	const mounted = root;
	root = undefined;
	if (mounted) await act(async () => mounted.unmount());
	document.body.innerHTML = "";
	vi.useRealTimers();
});

describe("a running device's screen in the Preview", () => {
	it("streams an Android screen, taps at the pixel clicked, sends its keys and stops the stream on close", async () => {
		const device = deviceApi();
		await mount({ platform: "android", id: "emulator-5554", name: "Pixel 8" });
		expect(device).toHaveBeenCalledWith(
			expect.objectContaining({ action: "streamStart", platform: "android", id: "emulator-5554", prefer: "frames" }),
		);
		const screen = document.querySelector('img[alt="Pixel 8\'s screen"]') as unknown as Record<string, unknown>;
		expect(screen).not.toBeNull();
		expect(document.querySelector("[data-orientation]")?.getAttribute("data-orientation")).toBe("portrait");
		// Shown at 270 x 600, the picture's own pixels are 1080 x 2400: a click maps to the device's pixel.
		Object.assign(screen, { getBoundingClientRect: () => ({ left: 10, top: 20, width: 270, height: 600 }) });
		await act(async () =>
			props<{ onClick?: (event: object) => void }>(screen).onClick?.({
				currentTarget: screen,
				clientX: 145,
				clientY: 320,
			}),
		);
		expect(device).toHaveBeenCalledWith({ action: "tap", id: "emulator-5554", x: 540, y: 1200 });
		const back = document.querySelector('button[aria-label="Back"]') as unknown as { click: () => void };
		await act(async () => back.click());
		expect(device).toHaveBeenCalledWith({ action: "key", id: "emulator-5554", key: "back" });
		const mounted = root;
		root = undefined;
		await act(async () => mounted?.unmount());
		expect(device).toHaveBeenLastCalledWith({ action: "streamStop", stream: 5 });
	});

	it("maps a tap onto a turned screen", async () => {
		const device = deviceApi(2400, 1080);
		await mount({ platform: "android", id: "emulator-5554", name: "Pixel 8" });
		expect(document.querySelector("[data-orientation]")?.getAttribute("data-orientation")).toBe("landscape");
		const screen = document.querySelector("img") as unknown as Record<string, unknown>;
		Object.assign(screen, { getBoundingClientRect: () => ({ left: 0, top: 0, width: 600, height: 270 }) });
		await act(async () =>
			props<{ onClick?: (event: object) => void }>(screen).onClick?.({
				currentTarget: screen,
				clientX: 150,
				clientY: 135,
			}),
		);
		expect(device).toHaveBeenCalledWith({ action: "tap", id: "emulator-5554", x: 600, y: 540 });
	});

	it("shows a Simulator's screen and types into it", async () => {
		const device = deviceApi(1179, 2556);
		await mount({ platform: "ios", id: "A1B2C3D4-0000-4000-8000-00000000000A", name: "iPhone 16" });
		expect(device).toHaveBeenCalledWith(expect.objectContaining({ action: "streamStart", platform: "ios" }));
		expect(document.querySelector('button[aria-label="Back"]')).toBeNull();
		expect(document.body.textContent).toContain("computer use");
		const field = document.querySelector('input[aria-label="Type into iPhone 16"]');
		expect(field).not.toBeNull();
		const input = props<{
			onChange: (event: object) => void;
			onKeyDown: (event: object) => void;
		}>(field);
		const key = (name: string) => ({ key: name, nativeEvent: { isComposing: false }, preventDefault: () => {} });
		// Empty: Backspace and Return are keys.
		await act(async () => input.onKeyDown(key("Backspace")));
		expect(device).toHaveBeenCalledWith({
			action: "key",
			platform: "ios",
			id: "A1B2C3D4-0000-4000-8000-00000000000A",
			key: "backspace",
		});
		await act(async () => input.onChange({ target: { value: "안녕 hi" } }));
		await act(async () => props<{ onKeyDown: (event: object) => void }>(field).onKeyDown(key("Enter")));
		expect(device).toHaveBeenCalledWith({
			action: "text",
			platform: "ios",
			id: "A1B2C3D4-0000-4000-8000-00000000000A",
			text: "안녕 hi",
		});
		expect(
			(document.querySelector('input[aria-label="Type into iPhone 16"]') as unknown as { value: string }).value,
		).toBe("");
		// An Enter that commits a Korean composition is the IME's, not a send.
		const sent = device.mock.calls.length;
		await act(async () =>
			props<{ onKeyDown: (event: object) => void }>(field).onKeyDown({
				key: "Enter",
				nativeEvent: { isComposing: true },
				preventDefault: () => {},
			}),
		);
		expect(device.mock.calls.length).toBe(sent);
	});
});
