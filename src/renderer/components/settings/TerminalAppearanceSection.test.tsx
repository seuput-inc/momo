/**
 * Settings › Appearance › Terminal: a Ghostty config this computer has is offered by name, its import shows the
 * size, the colors and what it could not take before anything applies, and applying it changes the panel's size and
 * colors on this device; the app theme's colors come back from the same menu. The GPU switch (unit 14) is on until
 * turned off, and only "off" is stored.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { THIS_COMPUTER_TAB } from "../../lib/local-files";
import {
	GPU_KEY,
	setTerminalFontScale,
	setTerminalGpu,
	setTerminalPalette,
	terminalFontScale,
	terminalGpuEnabled,
	terminalPalette,
} from "../../lib/terminal-appearance";
import { TerminalAppearanceSection } from "./TerminalAppearanceSection";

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

const GHOSTTY = [
	"# my setup",
	"font-family = Berkeley Mono",
	"font-size = 18",
	"background = #1a1b26",
	"foreground = #c0caf5",
	"palette = 1=#f7768e",
].join("\n");

const read = vi.fn(async (path: string) =>
	path === "~/.config/ghostty/config"
		? { ok: true, content: GHOSTTY, truncated: false, binary: false, size: GHOSTTY.length }
		: { ok: false, content: "", truncated: false, binary: false, size: 0, error: "ENOENT" },
);
Object.assign(window as unknown as Record<string, unknown>, { omp: { fs: { read }, system: {} } });

let root: Root | null = null;
async function settle(): Promise<void> {
	await act(async () => {
		const { promise, resolve } = Promise.withResolvers<void>();
		setTimeout(resolve, 0);
		await promise;
	});
}

async function mount(): Promise<void> {
	root = createRoot(document.body as unknown as Element);
	await act(async () =>
		root?.render(
			<I18nProvider>
				<TerminalAppearanceSection />
			</I18nProvider>,
		),
	);
	await settle();
}

/** Opens the Import menu and chooses `label` the way a pointer does. */
async function choose(label: string): Promise<void> {
	const trigger = document.body.querySelector('button[aria-label="Import"]');
	if (!trigger) throw new Error("no import menu");
	(trigger as unknown as { getBoundingClientRect: () => object }).getBoundingClientRect = () => ({
		left: 0,
		right: 0,
		top: 0,
		bottom: 0,
	});
	await act(async () => {
		trigger.dispatchEvent(new Event("click", { bubbles: true }));
	});
	const item = [...document.body.querySelectorAll('[role="menuitem"]')].find(
		candidate => candidate.textContent === label,
	) as unknown as Record<string, unknown> | undefined;
	const propsKey = item && Object.getOwnPropertyNames(item).find(name => name.startsWith("__reactProps$"));
	const props = item && propsKey ? (item[propsKey] as { onClick: (event: object) => void }) : undefined;
	if (!props) throw new Error(`no menu item ${label}`);
	await act(async () => props.onClick({ preventDefault: () => {} }));
	await settle();
}

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	document.body.innerHTML = "";
	setTerminalPalette(null);
	setTerminalFontScale(100);
	setTerminalGpu(true);
});

describe("TerminalAppearanceSection", () => {
	it("imports a Ghostty config after showing what it changes and what it leaves", async () => {
		await mount();
		await choose("From Ghostty");
		const preview = document.body.querySelector("[data-terminal-import-preview]");
		expect(preview?.querySelector('[data-import-change="fontScale"]')?.textContent).toBe("Text size 100% → 150%");
		expect(preview?.querySelector('[data-import-change="palette"]')?.textContent).toBe("Colors from config");
		expect(preview?.querySelector("[data-import-unsupported]")?.textContent).toContain("font-family");
		// The sample screen in the dialog already wears the file's colors; nothing has applied yet.
		expect(preview?.querySelector<HTMLElement>("[data-terminal-preview]")?.style.background).toBe("#1a1b26");
		expect(terminalPalette()).toBeNull();
		expect(terminalFontScale()).toBe(100);

		const apply = [...document.body.querySelectorAll('[role="dialog"] button')].find(
			button => button.textContent === "Import",
		);
		await act(async () => apply?.dispatchEvent(new Event("click", { bubbles: true })));
		await settle();
		expect(terminalFontScale()).toBe(150);
		expect(terminalPalette()).toMatchObject({
			name: "config",
			background: "#1a1b26",
			foreground: "#c0caf5",
			ansi: { red: "#f7768e" },
		});
		expect(document.body.querySelector("#setting-gui-terminalColors")?.textContent).toContain("Colors from config");

		await choose("Use the app theme's colors");
		expect(terminalPalette()).toBeNull();
		// This computer's configs, even while the window shows a paired computer's tab.
		expect(read.mock.calls.length).toBeGreaterThan(0);
		expect(read.mock.calls.every(call => (call as unknown[])[2] === THIS_COMPUTER_TAB)).toBe(true);
	});

	it("turns the GPU renderer off and on again for this device", async () => {
		const storage = new Map<string, string>();
		Object.assign(window as unknown as Record<string, unknown>, {
			localStorage: {
				getItem: (key: string) => storage.get(key) ?? null,
				setItem: (key: string, value: string) => storage.set(key, value),
				removeItem: (key: string) => storage.delete(key),
			},
		});
		await mount();
		const toggle = () =>
			document.body.querySelector<HTMLButtonElement>('#setting-gui-terminalGpu [role="switch"]') ??
			(() => {
				throw new Error("no GPU switch");
			})();
		expect(terminalGpuEnabled()).toBe(true);
		expect(toggle().getAttribute("aria-checked")).toBe("true");
		await act(async () => toggle().dispatchEvent(new Event("click", { bubbles: true })));
		expect(terminalGpuEnabled()).toBe(false);
		expect(storage.get(GPU_KEY)).toBe("off");
		expect(toggle().getAttribute("aria-checked")).toBe("false");
		await act(async () => toggle().dispatchEvent(new Event("click", { bubbles: true })));
		expect(terminalGpuEnabled()).toBe(true);
		expect(storage.has(GPU_KEY)).toBe(false);
	});
});
