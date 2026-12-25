/** The side panel beside a bot group's room: its two views, kept apart from the chats', and what may stand in them. */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import type { Bot, Room } from "../../../shared/bots";
import { useChatInspector, useInspectorNeedsYou } from "../../hooks/use-chat-inspector";
import { I18nProvider } from "../../lib/i18n";
import { useBotsStore } from "../../stores/bots";
import { openPageTab, usePageTabs } from "../../stores/page-tabs";
import { showsPanel, useUiStore } from "../../stores/ui";
import type * as PanelViews from "./PanelViews";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });

// Typed as the whole module: DockedPanel reads the divider from it whenever its own import settles, so a missing export
// fails some runs only.
vi.mock(
	"./PanelViews",
	async (): Promise<typeof PanelViews> => ({
		PanelDockControls: (await import("./PanelDock")).PanelDockControls,
		PanelStrip: (await import("./PanelStrip")).PanelStrip,
		PanelView: ({ panelTab }: { panelTab: string }) => <p data-view={panelTab} />,
	}),
);
const { PanelContainer, preloadPanelViews } = await import("./PanelContainer");
beforeAll(() => preloadPanelViews());

const bot = (id: string) => ({ id, name: id, folder: `/b/${id}`, home: null, sessions: [] }) as unknown as Bot;
const item = (id: string, owner: string, status = "needs_you") => ({ id, bot: owner, status, number: 1, title: id });

let root: Root;
let needs = 0;
const $ = (selector: string) => document.querySelector(selector) as unknown as HTMLElement | null;
const view = () => $("[data-view]")?.getAttribute("data-view") ?? null;
const ui = () => useUiStore.getState();
function Shell() {
	useChatInspector(false);
	needs = useInspectorNeedsYou();
	return useUiStore(showsPanel) ? <PanelContainer /> : null;
}

beforeEach(async () => {
	useBotsStore.setState({
		state: {
			bots: [bot("ada"), bot("rex"), bot("solo")],
			items: [item("i1", "ada"), item("i2", "rex"), item("i3", "rex", "working"), item("i4", "solo")],
			rooms: [{ id: "r1", name: "Crew", members: ["ada", "rex"], messages: [], threads: {} } as unknown as Room],
		} as never,
	});
	useUiStore.setState({ destination: "session", pageTab: null, panelTab: "work", panelVisible: true });
	const container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container as unknown as Element);
	await act(async () =>
		root.render(
			<I18nProvider>
				<Shell />
			</I18nProvider>,
		),
	);
});
afterEach(async () => {
	await act(async () => root.unmount());
	document.body.innerHTML = "";
	usePageTabs.setState({ tabs: [], order: [] });
	useBotsStore.getState().reset();
	useUiStore.setState({ destination: "session", pageTab: null, panelTab: "work" });
});

it("opens on the group's items, keeps its own view, and gives a chat's panel back as it was", async () => {
	await act(async () => ui().setPanelTab("diff"));
	await act(async () => openPageTab("room", "r1"));
	expect(view()).toBe("room-items");
	// The members' waiting items, no other bot's; a session's tools do not stand beside a room.
	expect(needs).toBe(2);
	const tabs = [...document.querySelectorAll("[data-room-views] [data-tab-id]")];
	expect(tabs.map(tab => tab.textContent)).toEqual(["Items2", "Members"]);
	expect($("[data-panel-views], [data-bot-workspace-views]")).toBeNull();
	await act(async () => $('[data-room-views] [data-tab-id="room-members"]')?.click());
	expect(view()).toBe("room-members");

	await act(async () => ui().closeDestination());
	expect(ui().panelTab).toBe("diff");
	await act(async () => openPageTab("room", "r1"));
	expect(view()).toBe("room-members");
});

it("shows a file or page a link opened, never a tool of the session under the room", async () => {
	await act(async () => openPageTab("room", "r1"));
	await act(async () => ui().setPanelTab("terminal"));
	expect(view()).toBe("room-items");
	await act(async () => ui().setPanelTab("files"));
	expect(view()).toBe("files");
	// A bot's page is its items and settings itself: no panel stands beside it.
	await act(async () => openPageTab("bot", "ada"));
	expect(view()).toBeNull();
});
