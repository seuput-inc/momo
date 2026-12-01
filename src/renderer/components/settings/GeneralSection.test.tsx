/**
 * Settings › General › Notification sound on a paired web page while the host plays its own sound file
 * (`notificationTone` "file" is the host's preference): the tone list shows that file as the chosen sound, Play plays
 * it, and choosing a built-in tone switches to it. Only the desktop window picks a file (a page has no host dialog).
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { useUiStore } from "../../stores/ui";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });

const web = vi.hoisted(() => ({ on: false }));
vi.mock("../../web/runtime", () => ({ webRuntime: () => (web.on ? {} : null), pageMayUse: () => true }));
const preview = vi.hoisted(() => vi.fn(async () => {}));
vi.mock("../../lib/notification-sound", async importOriginal => ({
	...(await importOriginal<typeof import("../../lib/notification-sound")>()),
	previewNotificationSound: preview,
}));
// The rows around the notification sound read the host and accounts; they are not what this file checks.
vi.mock("./GithubAccountSection", () => ({ GithubAccountSection: () => null }));
vi.mock("./LaunchSettings", () => ({ ProxyRow: () => null }));
vi.mock("./OutputStyleRow", () => ({ OutputStyleRow: () => null }));
vi.mock("./ProfileSection", () => ({ ProfileSection: () => null }));
vi.mock("./ReplyLanguageRow", () => ({ ReplyLanguageRow: () => null }));
vi.mock("./TerminalShellRow", () => ({ TerminalShellRow: () => null }));

const { GeneralSection } = await import("./GeneralSection");

const set = vi.fn(async (_key: string, _value: unknown) => {});
const showOpenDialog = vi.fn(async () => null);
Object.assign(window as unknown as Record<string, unknown>, {
	omp: { prefs: { get: async () => undefined, set }, system: { showOpenDialog } },
});

let root: Root | null = null;

async function mount(): Promise<void> {
	root = createRoot(document.body as unknown as globalThis.Element);
	await act(async () => {
		root?.render(
			<I18nProvider>
				<GeneralSection />
			</I18nProvider>,
		);
	});
}

const row = () => document.body.querySelector("#setting-gui-notificationSound") as HTMLElement;
const select = () => row().querySelector("select") as HTMLSelectElement;
const options = () => Array.from(select().querySelectorAll("option")) as HTMLOptionElement[];
const chosen = () => options().find(option => option.selected);
const buttons = () => Array.from(row().querySelectorAll("button")) as HTMLButtonElement[];

async function choose(value: string): Promise<void> {
	for (const item of options()) {
		if (item.value === value) item.setAttribute("selected", "");
		else item.removeAttribute("selected");
	}
	await act(async () => {
		select().dispatchEvent(new Event("change", { bubbles: true }));
	});
}

beforeEach(() => {
	set.mockClear();
	preview.mockClear();
	showOpenDialog.mockClear();
	useUiStore.setState({
		notificationSound: true,
		notificationVolume: 60,
		notificationTone: "file",
		notificationSoundFile: "/Users/me/ding.wav",
		notificationSoundFileProblem: null,
	});
});

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	web.on = false;
	useUiStore.setState({ notificationTone: "chime", notificationSoundFile: null, notificationSound: false });
});

describe("GeneralSection notification sound", () => {
	it("shows the host's sound file as the chosen sound on a paired page, and a built-in tone switches to it", async () => {
		web.on = true;
		await mount();
		// The list says what plays: the host's file, not the first built-in tone.
		expect(chosen()?.value).toBe("file");
		expect(chosen()?.textContent).toBe("ding.wav");
		// No file picker on a page: its open dialog picks a file of the phone, never one of the host's.
		expect(buttons().map(button => button.textContent)).not.toContain("Choose a sound file");

		await act(async () => {
			buttons()
				.find(button => button.textContent?.includes("Play"))
				?.click();
		});
		expect(preview).toHaveBeenLastCalledWith(60, "file");

		// "Chime" is not already selected, so choosing it is a change the page saves.
		await choose("chime");
		expect(set).toHaveBeenCalledWith("notificationTone", "chime");
		expect(useUiStore.getState().notificationTone).toBe("chime");
		expect(chosen()?.value).toBe("chime");
		expect(showOpenDialog).not.toHaveBeenCalled();
	});

	it("keeps the host's file in a paired page's list after a built-in tone, so the page can choose it again", async () => {
		web.on = true;
		useUiStore.setState({ notificationTone: "pop" });
		await mount();
		expect(chosen()?.value).toBe("pop");
		await choose("file");
		expect(set).toHaveBeenCalledWith("notificationTone", "file");
		expect(useUiStore.getState().notificationTone).toBe("file");
		expect(showOpenDialog).not.toHaveBeenCalled();
	});

	it("offers no file entry on a paired page when the host has no sound file", async () => {
		web.on = true;
		useUiStore.setState({ notificationTone: "chime", notificationSoundFile: null });
		await mount();
		expect(options().map(option => option.value)).toEqual(["chime", "pop", "bell", "tick"]);
	});

	it("offers the file entry and its picker on the desktop", async () => {
		await mount();
		expect(chosen()?.value).toBe("file");
		expect(buttons().some(button => button.textContent === "Choose a sound file")).toBe(true);
	});
});
