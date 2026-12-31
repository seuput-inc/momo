/** A page tab on screen: the bar of a page without the strip, and a bot's page kept mounted behind other tabs. */
import { parseHTML } from "linkedom";
import { act, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Bot, Room } from "../../../shared/bots";
import { I18nProvider } from "../../lib/i18n";
import { closePageTab } from "../../lib/strip-tabs";
import { setBotFileDraft, unsavedBotFiles } from "../../stores/bot-file-drafts";
import { useBotsStore } from "../../stores/bots";
import { useHostedSessionsStore } from "../../stores/hosted-sessions";
import { openPageTab, type PageTab, usePageTabs } from "../../stores/page-tabs";
import { useUiStore } from "../../stores/ui";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });

let mounts = 0;
vi.mock("../bots/PageTabView", () => ({
	PageTabView: ({ tab }: { tab: PageTab }) => {
		const [mount] = useState(() => ++mounts);
		return <p data-view={tab.id}>{mount}</p>;
	},
}));
const { PageTabArea } = await import("./PageTabArea");

let root: Root;
const $ = (selector: string) => document.querySelector(selector) as unknown as HTMLElement | null;
const draw = (desktopChrome: boolean) =>
	act(async () =>
		root.render(
			<I18nProvider>
				<PageTabArea desktopChrome={desktopChrome} />
			</I18nProvider>,
		),
	);

beforeEach(() => {
	const container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container as unknown as Element);
});
afterEach(async () => {
	await act(async () => root.unmount());
	document.body.innerHTML = "";
	usePageTabs.setState({ tabs: [], order: [] });
	useUiStore.setState({ destination: "session", pageTab: null, sidebarVisible: false });
});

it("keeps a bot's page mounted behind the other tabs, and a group's room only while it shows", async () => {
	await draw(true);
	expect($("[data-view]")).toBeNull();
	await act(async () => openPageTab("bot", "ada"));
	const first = $('[data-view="bot:ada"]')?.textContent;
	expect(first).toBeTruthy();
	// The desktop has its strip: no second bar.
	expect($("[data-page-tab-bar]")).toBeNull();

	await act(async () => openPageTab("room", "r1"));
	expect($('[data-view="room:r1"]')?.parentElement?.className).not.toBe("hidden");
	expect($('[data-view="bot:ada"]')?.parentElement?.className).toBe("hidden");
	await act(async () => useUiStore.getState().closeDestination());
	expect($('[data-view="room:r1"]')).toBeNull();
	await act(async () => openPageTab("bot", "ada"));
	expect($('[data-view="bot:ada"]')?.textContent).toBe(first);
});

it("asks before ✕ drops a bot's unsaved edits: Cancel keeps them, Discard closes the tab", async () => {
	const base = { exists: true, content: "Kind.", mtimeMs: 1, topics: [], history: [] };
	const button = (name: string) =>
		[...document.querySelectorAll('[role="dialog"] button')].find(
			known => known.textContent === name,
		) as unknown as HTMLElement;
	await draw(false);
	await act(async () => openPageTab("bot", "ada"));
	await act(async () => setBotFileDraft("ada", "SOUL.md", { base, content: "Brief." }));
	await act(async () => $("[data-page-tab-close]")?.click());
	expect($('[role="dialog"]')?.textContent).toContain("SOUL.md");
	await act(async () => button("Cancel").click());
	expect($('[role="dialog"]')).toBeNull();
	expect(usePageTabs.getState().tabs).toHaveLength(1);
	expect(unsavedBotFiles("ada")).toEqual(["SOUL.md"]);
	await act(async () => $("[data-page-tab-close]")?.click());
	await act(async () => button("Discard").click());
	expect(usePageTabs.getState().tabs).toEqual([]);
	expect(unsavedBotFiles("ada")).toEqual([]);
});

it("marks a group at work in the bar with the strip's spinner, without counts or who answers", async () => {
	const { state } = useBotsStore.getState();
	const otherChat = "/s/ada-other";
	const ada = { id: "ada", name: "Ada", folder: "/b/ada", sessions: [otherChat] } as unknown as Bot;
	const crew = (turn: "asked" | "replied") => {
		const turns = [{ bot: "ada", name: "Ada", state: turn, at: "" }];
		const messages = [{ id: "m1", seq: 1, at: "", author: "owner", name: "", text: "go", turns, hops: 0 }];
		return {
			id: "r1",
			name: "Crew",
			members: ["ada"],
			messages,
			lastSeq: 1,
			seen: {},
			threads: {},
		} as unknown as Room;
	};
	const show = (turn: "asked" | "replied") =>
		act(async () => useBotsStore.setState({ state: { ...state, bots: [ada], items: [], rooms: [crew(turn)] } }));
	const bar = () => $("[data-page-tab-bar]");
	await show("asked");
	await draw(false);
	await act(async () => openPageTab("room", "r1"));
	expect(bar()?.querySelector('[role="status"] svg')).not.toBeNull();
	expect(bar()?.textContent).toBe("CrewWorking");
	expect(bar()?.querySelector(".omp-titlebar-status")?.getAttribute("data-tone")).toBe("busy");
	await show("replied");
	expect(bar()?.querySelector(".omp-titlebar-status")?.getAttribute("data-tone")).toBe("ready");
	expect(bar()?.textContent).toBe("CrewReady");
	const chat = {
		sessionPath: otherChat,
		tabId: "other",
		cwd: "/w",
		kind: "agent" as const,
		status: "running" as const,
		settling: true as const,
		agents: [],
	};
	try {
		await act(async () => useHostedSessionsStore.setState({ summaries: { "": { version: "1", sessions: [chat] } } }));
		expect(bar()?.textContent).toBe("CrewWorking");
		expect(bar()?.querySelector('[data-face-mood="thinking"]')?.getAttribute("data-bot-face")).toBe("ada");
	} finally {
		await act(async () => useHostedSessionsStore.setState({ summaries: {} }));
	}
	expect(bar()?.textContent).toBe("CrewReady");
	// The bar ends as a bot chat's does: the group's menu, then the side panel's button, and no ✕ (#1049).
	const buttons = [...(bar()?.querySelectorAll("[data-titlebar-actions] button") ?? [])];
	expect(buttons.map(button => button.getAttribute("aria-label"))).toEqual(["Crew menu", "Side panel"]);
	expect($("[data-page-tab-close]")).toBeNull();
	await act(async () => useBotsStore.setState({ state }));
});

it("gives a page without the strip the list's button, and a bot's page its ✕", async () => {
	await draw(false);
	await act(async () => openPageTab("room", "r1"));
	expect($("[data-page-tab-bar]")?.textContent).toContain("Bot groups");
	await act(async () => $("[data-page-tab-bar] button")?.click());
	expect(useUiStore.getState().sidebarVisible).toBe(true);
	// A room has the side panel's button, as a chat's bar does; a bot's page has no panel beside it.
	useUiStore.setState({ panelVisible: false });
	await act(async () => $("[data-page-tab-bar] [data-panel-toggle] button")?.click());
	expect(useUiStore.getState().panelVisible).toBe(true);
	expect($("[data-page-tab-close]")).toBeNull();
	await act(async () => closePageTab("room:r1"));
	await act(async () => openPageTab("bot", "ada"));
	expect($("[data-page-tab-bar] [data-panel-toggle]")).toBeNull();
	await act(async () => $("[data-page-tab-close]")?.click());
	expect(usePageTabs.getState().tabs).toEqual([]);
	expect(useUiStore.getState().destination).toBe("session");
});
