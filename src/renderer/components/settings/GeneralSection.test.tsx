import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });

const web = vi.hoisted(() => ({ on: false }));
vi.mock("../../web/runtime", () => ({ webRuntime: () => (web.on ? {} : null), pageMayUse: () => true }));
vi.mock("./GithubAccountSection", () => ({ GithubAccountSection: () => null }));
vi.mock("./LaunchSettings", () => ({ ProxyRow: () => null }));
vi.mock("./OutputStyleRow", () => ({ OutputStyleRow: () => null }));
vi.mock("./ProfileSection", () => ({ ProfileSection: () => null }));
vi.mock("./ReplyLanguageRow", () => ({ ReplyLanguageRow: () => null }));
vi.mock("./TerminalShellRow", () => ({ TerminalShellRow: () => null }));

const { GeneralSection } = await import("./GeneralSection");

Object.assign(window as unknown as Record<string, unknown>, {
	omp: { prefs: { get: async () => undefined, set: vi.fn() } },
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

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	web.on = false;
});

describe("GeneralSection", () => {
	it.each([false, true])("keeps language and window settings without retired controls (web = %s)", async paired => {
		web.on = paired;
		await mount();
		expect(document.getElementById("setting-gui-language")).not.toBeNull();
		expect(document.getElementById("setting-gui-linkPreview")).not.toBeNull();
		expect(document.querySelector('[id^="setting-gui-notification"], [data-notify-test]')).toBeNull();
	});
});
