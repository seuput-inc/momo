import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, type Mock, vi } from "vitest";
import type { Bot, BotsRequest, BotsState, Item } from "../../../shared/bots";
import { projectLegacyItemsV2 } from "../../../shared/items-v2";
import { useChatInspector } from "../../hooks/use-chat-inspector";
import { useCurrentSessionTitle } from "../../hooks/use-current-session-title";
import { I18nProvider } from "../../lib/i18n";
import { TabRuntimeProvider } from "../../lib/tab-runtime-provider";
import { ensureBots, resetBotsForTest, useBotsStore } from "../../stores/bots";
import { resetSessionListFeeds, sessionListFeed } from "../../stores/session-list";
import { type SessionTab, useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";
import { BotToolCard } from "../chat/bots/BotCards";
import { PanelToggle } from "../layout/PanelToggle";
import { BotInspectorHome } from "./BotActivity";
import { BotsPage } from "./BotsPage";
import { itemPlace, panelItemsOwner, showBotItemInPanel } from "./items/item-place";
import { useItemsUi } from "./items/item-store";

const AT = "2026-12-01T00:00:00Z";
const bot: Bot = {
	id: "maple",
	name: "Maple",
	folder: "/bots/maple",
	home: "/s/maple-home.jsonl",
	sessions: ["/s/maple-home.jsonl"],
	paused: false,
	model: null,
	autoApprove: false,
	reach: [],
	staleDays: null,
	lookAround: null,
	tidy: null,
	quiet: [],
	createdAt: AT,
};

function item(id: string, number: number, extra: Partial<Item>): Item {
	return {
		id,
		number,
		bot: bot.id,
		session: bot.home ?? "",
		title: `Item ${number}`,
		status: "working",
		links: [],
		createdAt: AT,
		updatedAt: AT,
		events: [],
		version: 1,
		...extra,
	};
}

const asking = item("ask-3", 3, {
	title: "Pick the release window",
	status: "needs_you",
	question: { id: 31, text: "When should the release go out?", options: ["Today", "Tomorrow"], recommended: 0 },
	events: [{ id: 31, at: AT, actor: "bot", kind: "asked", text: "When should the release go out?" }],
});
const working = item("work-2", 2, { title: "Tidy the changelog" });

const botTab: SessionTab = {
	id: "t-bot",
	cwd: bot.folder,
	kind: "agent",
	sessionPath: bot.home ?? "",
	status: "ready",
	unreadDone: false,
};
const plainTab: SessionTab = {
	id: "t-plain",
	cwd: "/work/other",
	kind: "agent",
	sessionPath: "/s/other.jsonl",
	status: "ready",
	unreadDone: false,
};

let root: Root;
let command: Mock<(request: BotsRequest) => Promise<BotsState>>;
const initialUi = useUiStore.getState();
const initialBots = useBotsStore.getState();

function click(selector: string) {
	const element = globalThis.document.querySelector(selector);
	if (!element) throw new Error(`Missing ${selector}`);
	return act(async () => {
		element.dispatchEvent(new globalThis.Event("click", { bubbles: true, cancelable: true }));
	});
}

beforeEach(() => {
	const { window, document, HTMLElement, Event, Node } = parseHTML("<html><body></body></html>");
	for (const [key, value] of Object.entries({
		window,
		document,
		HTMLElement,
		Event,
		Node,
		IS_REACT_ACT_ENVIRONMENT: true,
		requestAnimationFrame: (callback: () => void) => setTimeout(callback, 0),
		cancelAnimationFrame: (id: ReturnType<typeof setTimeout>) => clearTimeout(id),
	})) {
		vi.stubGlobal(key, value);
	}
	const state: BotsState = { bots: [bot], items: [asking, working] };
	command = vi.fn(async (_request: BotsRequest) => state);
	Reflect.set(window, "omp", {
		bots: { command, onChanged: () => () => {}, onItemsV2Changed: () => () => {} },
		schedules: {
			command: vi.fn(async () => ({ schedules: [], paused: false, runs: [], nextRuns: {} })),
			onState: () => () => {},
			onHostState: () => () => {},
		},
		sessions: {
			list: vi.fn(async () => []),
			listShared: vi.fn(async () => ({ version: "1.1", sessions: [] })),
			onChanged: () => () => {},
		},
		events: { onSessionsChanged: () => () => {} },
	});
	resetSessionListFeeds();
	sessionListFeed("global").store.setState({ sessions: [], isLoading: false, live: true, error: null });
	useBotsStore.setState({ state, command });
	useTabsStore.setState({ activeTabId: botTab.id, tabs: [botTab, plainTab] });
	useUiStore.setState({ panelVisible: false, panelTab: "files", destination: "session" });
	root = createRoot(globalThis.document.body);
});

afterEach(async () => {
	await act(async () => root.unmount());
	useItemsUi.setState({ open: {}, pending: {} });
	useUiStore.setState(initialUi);
	resetBotsForTest();
	useBotsStore.setState(initialBots);
	useTabsStore.setState({ tabs: [], activeTabId: null });
	resetSessionListFeeds();
	vi.unstubAllGlobals();
});

describe("the side panel's bot Home", () => {
	it("groups planned and waiting items and keeps agent markers out of automation titles", async () => {
		const title = "Review the next release checklist and publish the weekly report";
		const items = [
			asking,
			working,
			item("p", 4, { status: "planned" }),
			item("w", 5, { status: "waiting" }),
			...Array.from({ length: 51 }, (_, i) =>
				item(`closed-${i}`, i + 6, {
					status: i === 0 ? "done" : "canceled",
					closedAt: AT,
				}),
			),
		];
		window.omp.bots.itemsV2 = async (_device, request) =>
			projectLegacyItemsV2(request, { version: "fixture.1", state: { bots: [bot], items } });
		ensureBots();
		vi.mocked(window.omp.schedules.command).mockResolvedValue({
			paused: false,
			runs: [],
			nextRuns: {},
			schedules: [
				{
					id: "weekly",
					name: `[agent] ${bot.name}: ${title}`,
					cwd: bot.folder,
					enabled: true,
					prompt: title,
					frequency: { kind: "interval", minutes: 60 },
					createdAt: AT,
					autoApprove: false,
					model: null,
				},
			],
		});
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotInspectorHome bot={bot} />
				</I18nProvider>,
			),
		);
		const counts = [...document.querySelectorAll("[data-inspector-bot] [role=group] > span")];
		expect(counts.map(badge => badge.textContent)).toEqual(["Working 1", "Waiting 2", "Done 1"]);
		expect(document.querySelector("[data-bot-automation] [data-list-row-title]")?.textContent).toBe(title);
		expect(document.querySelector("[data-bot-automations]")?.textContent).not.toContain("Ask Maple in chat");
	});

	it("lists the bot's questions under Needs you, opens one in place with its quick replies, and answers through the core", async () => {
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotInspectorHome bot={bot} />
				</I18nProvider>,
			),
		);
		const doc = globalThis.document;
		const needs = doc.querySelector("[data-inspector-needs]");
		expect(needs?.textContent).toContain("#3 Pick the release window");
		expect(needs?.textContent).toContain("When should the release go out?");
		expect(doc.querySelector('[data-inspector-needs] [data-inspector-needs-you="work-2"]')).toBeNull();
		expect(doc.querySelector('[data-inspector-items] [data-inspector-open-item="work-2"]')).not.toBeNull();

		await click('[data-inspector-needs-you="ask-3"] button');
		expect(useItemsUi.getState().open[panelItemsOwner(bot)]).toBe(itemPlace(bot.id, undefined, "ask-3"));
		expect(doc.querySelector('[data-inspector-item="ask-3"] [data-bot-item-page="ask-3"]')).not.toBeNull();
		expect(doc.querySelector("[data-bot-item-question='31']")?.textContent).toContain("Today");

		await click('[data-bot-item-question="31"] [data-choice="Today"]');
		expect(command).toHaveBeenCalledWith(
			expect.objectContaining({ action: "item", id: "ask-3", answer: { text: "Today", question: 31 } }),
		);

		await click("[data-bot-item-back]");
		expect(useItemsUi.getState().open[panelItemsOwner(bot)]).toBeNull();
		expect(doc.querySelector("[data-inspector-needs]")).not.toBeNull();
	});
});

function Shell() {
	useChatInspector(false);
	return <PanelToggle />;
}

describe("the panel toggle and an item opened from the chat", () => {
	it("counts the bot chat's questions on the closed panel's toggle, and an item chip opens the panel on that item", async () => {
		await act(async () =>
			root.render(
				<I18nProvider>
					<Shell />
				</I18nProvider>,
			),
		);
		const doc = globalThis.document;
		// The bot chat's choice starts on the bot's Home; a person closed the panel.
		expect(useUiStore.getState().panelTab).toBe("bot-home");
		await act(async () => useUiStore.setState({ panelVisible: false }));
		expect(doc.querySelector("[data-panel-needs-you]")?.textContent).toBe("1");
		expect(doc.querySelector('[data-tour="panel"]')?.getAttribute("aria-label")).toContain("1");

		await act(async () => showBotItemInPanel(bot, "ask-3"));
		expect(useUiStore.getState()).toMatchObject({ panelVisible: true, panelTab: "bot-home" });
		expect(useItemsUi.getState().open[panelItemsOwner(bot)]).toBe(itemPlace(bot.id, undefined, "ask-3"));
		expect(doc.querySelector("[data-panel-needs-you]")).toBeNull();
	});

	it("opens the panel on the item once its bot chat shows, leaving the chat it came from as it was", async () => {
		useTabsStore.setState({ activeTabId: plainTab.id });
		await act(async () =>
			root.render(
				<I18nProvider>
					<Shell />
				</I18nProvider>,
			),
		);
		await act(async () => useUiStore.setState({ panelVisible: false, panelTab: "files" }));
		expect(globalThis.document.querySelector("[data-panel-needs-you]")).toBeNull();

		// Asked for from another chat (the question inbox): nothing moves until the bot's chat is the one shown.
		await act(async () => showBotItemInPanel(bot, "ask-3"));
		expect(useUiStore.getState()).toMatchObject({ panelVisible: false, panelTab: "files" });

		await act(async () => useTabsStore.setState({ activeTabId: botTab.id }));
		expect(useUiStore.getState()).toMatchObject({ panelVisible: true, panelTab: "bot-home" });

		// Back in the plain chat its own closed Files panel is restored.
		await act(async () => useTabsStore.setState({ activeTabId: plainTab.id }));
		expect(useUiStore.getState()).toMatchObject({ panelVisible: false, panelTab: "files" });
	});
});

describe("the bot chat's item chip", () => {
	it("draws the bot's ask as one line naming the item, and its chip opens that item in the side panel", async () => {
		await act(async () =>
			root.render(
				<I18nProvider>
					<Shell />
					<TabRuntimeProvider tabId={botTab.id}>
						<BotToolCard
							args={{ action: "set", item: "#3", ask: "When should the release go out?", options: ["Today"] }}
							failed={false}
							kind="itemNotes"
							result={{
								content: [
									{
										type: "text",
										text: "Item #3 [needs_you] Pick the release window — asks: When should the release go out? (Today) [question 31]",
									},
								],
							}}
							toolName="momo_item"
						/>
					</TabRuntimeProvider>
				</I18nProvider>,
			),
		);
		await act(async () => useUiStore.setState({ panelVisible: false }));
		const doc = globalThis.document;
		const row = doc.querySelector('[data-bot-card="itemNotes"]');
		expect(row?.textContent).toContain("Asked you on");
		expect(row?.textContent).toContain("#3 Pick the release window");
		expect(row?.textContent).not.toContain("asks:");
		await click('[data-bot-card-item="3"]');
		expect(useUiStore.getState()).toMatchObject({ panelVisible: true, panelTab: "bot-home" });
		expect(useItemsUi.getState().open[panelItemsOwner(bot)]).toBe(itemPlace(bot.id, undefined, "ask-3"));
	});
});

function HomeTitle() {
	return <h1>{useCurrentSessionTitle().title}</h1>;
}

it("names an unindexed Home in the title bar and opens it directly from the Bots list", async () => {
	const open = vi.spyOn(useTabsStore.getState(), "openTab").mockResolvedValue(botTab.id);
	try {
		await act(async () =>
			root.render(
				<I18nProvider>
					<HomeTitle />
					<BotsPage />
					<BotToolCard
						kind="botOffers"
						toolName="momo_bot"
						args={{ name: bot.name }}
						result={null}
						failed={false}
					/>
					<BotToolCard
						kind="botRequests"
						toolName="momo_session_send"
						args={{ session: "bot:Maple" }}
						result={null}
						failed={false}
					/>
				</I18nProvider>,
			),
		);
		expect(document.querySelector("h1")?.textContent).toBe("Home chat");
		await click('[data-bots-page-row="maple"]');
		for (const [group, text] of [
			["botOffers", "Maple"],
			["botRequests", "Maple"],
		]) {
			const button = [...document.querySelectorAll(`[data-bot-card="${group}"] button`)].find(b =>
				b.textContent?.includes(text),
			);
			expect(button).toBeDefined();
			await act(async () => (button as HTMLButtonElement).click());
		}
		expect(open).toHaveBeenCalledTimes(3);
		expect(open).toHaveBeenCalledWith({ cwd: bot.folder, localBot: bot.id, botHome: { id: bot.id, rotate: false } });
	} finally {
		open.mockRestore();
	}
});
