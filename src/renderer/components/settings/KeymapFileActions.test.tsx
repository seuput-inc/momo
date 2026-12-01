/**
 * Settings › Keyboard's file actions: Save writes this computer's shortcuts as a keymap file, Open shows what a file
 * would change and what in it is wrong, and only Use these shortcuts applies it, leaving out the entries with errors.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { THIS_COMPUTER_TAB } from "../../lib/local-files";
import { useUiStore } from "../../stores/ui";
import { KeymapFileActions } from "./KeymapFileActions";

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

const FILE = JSON.stringify({
	version: 1,
	keybindings: { retry: ["ctrl+alt+r"], "pr.center": ["⌘N"], "no.such": ["⌥X"] },
});

const saveImage = vi.fn(async (_name: string, _mime: string, _data: string) => ({ saved: true }));
const showOpenDialog = vi.fn(async () => ["/Users/me/momo-keybindings.json"]);
const read = vi.fn(async () => ({ ok: true, content: FILE, truncated: false, binary: false, size: FILE.length }));
const set = vi.fn(async (_key: string, _value: unknown) => {});
const get = vi.fn(async () => undefined);
Object.assign(window as unknown as Record<string, unknown>, {
	omp: { system: { saveImage, showOpenDialog }, fs: { read }, prefs: { get, set } },
});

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
				<KeymapFileActions />
			</I18nProvider>,
		),
	);
}

async function press(text: string): Promise<void> {
	const button = [...document.body.querySelectorAll("button")].find(candidate => candidate.textContent === text);
	if (!button) throw new Error(`no button ${text}`);
	await act(async () => button.dispatchEvent(new Event("click", { bubbles: true })));
	await settle();
}

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	document.body.innerHTML = "";
	useUiStore.setState({ keymapOverrides: {}, keymapHydrated: false });
});

describe("KeymapFileActions", () => {
	it("saves the shortcuts as a keymap file", async () => {
		useUiStore.setState({ keymapOverrides: { retry: ["⌥⌃R"] }, keymapHydrated: true });
		await mount();
		await press("Save to file");
		const [name, mime, data] = saveImage.mock.calls[0] ?? [];
		expect([name, mime]).toEqual(["momo-keybindings.json", "application/json"]);
		const text = new TextDecoder().decode(Uint8Array.from(atob(data ?? ""), char => char.charCodeAt(0)));
		expect(JSON.parse(text)).toEqual({ version: 1, keybindings: { retry: ["⌥⌃R"] } });
	});

	it("opens a file to a preview and applies only what has no error", async () => {
		useUiStore.setState({ keymapOverrides: { dequeue: ["⌥⌃↑"] }, keymapHydrated: true });
		await mount();
		await press("Open from file");
		const preview = document.body.querySelector("[data-keymap-file-preview]");
		expect(preview?.querySelectorAll("[data-keymap-file-changes] li")).toHaveLength(2);
		const problems = [...(preview?.querySelectorAll("[data-keymap-file-diagnostics] li") ?? [])];
		expect(problems.map(item => item.getAttribute("data-severity"))).toEqual(["warning", "error"]);
		// Nothing applies before the person says so.
		expect(useUiStore.getState().keymapOverrides).toEqual({ dequeue: ["⌥⌃↑"] });

		await press("Use these shortcuts");
		expect(useUiStore.getState().keymapOverrides).toEqual({ retry: ["⌥⌃R"] });
		expect(set).toHaveBeenLastCalledWith("keymapOverrides", { retry: ["⌥⌃R"] });
		// The file picked on this computer is read here, even while the window shows a paired computer's tab.
		expect(read).toHaveBeenLastCalledWith("/Users/me/momo-keybindings.json", expect.any(Number), THIS_COMPUTER_TAB);
	});

	it("shows the changes again when the shortcuts changed after the preview, before replacing them", async () => {
		useUiStore.setState({ keymapOverrides: {}, keymapHydrated: true });
		await mount();
		await press("Open from file");
		expect(document.body.querySelectorAll("[data-keymap-file-changes] li")).toHaveLength(1);
		// Another window (or the shortcut editor) changed a shortcut while the preview was open.
		useUiStore.setState({ keymapOverrides: { dequeue: ["⌥⌃↑"] } });
		await press("Use these shortcuts");
		expect(useUiStore.getState().keymapOverrides).toEqual({ dequeue: ["⌥⌃↑"] });
		expect(document.body.querySelectorAll("[data-keymap-file-changes] li")).toHaveLength(2);
		await press("Use these shortcuts");
		expect(useUiStore.getState().keymapOverrides).toEqual({ retry: ["⌥⌃R"] });
	});
});
