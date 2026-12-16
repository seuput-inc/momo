import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Bot } from "../../../shared/bots";
import type { SessionInfo } from "../../../shared/ipc-types";
import { I18nProvider, translate } from "../../lib/i18n";
import { ensureBots, resetBotsForTest, useBotsStore } from "../../stores/bots";
import { resetSessionListFeeds, sessionListFeed } from "../../stores/session-list";
import { type SessionTab, useTabsStore } from "../../stores/tabs";
import { useToastStore } from "../../stores/toast";
import { BotChats } from "./BotChats";

function reactProps<T extends object>(node: Element | null): T {
	if (!node) throw new Error("Missing element");
	const key = Object.keys(node).find(name => name.startsWith("__reactProps$"));
	if (!key) throw new Error("Missing React props");
	return (node as unknown as Record<string, T>)[key] as T;
}

const bot: Bot = {
	id: "ada",
	name: "Ada",
	folder: "/bots/ada",
	home: "/s/home.jsonl",
	sessions: ["/s/home.jsonl", "/s/side.jsonl"],
	paused: false,
	model: null,
	autoApprove: false,
	reach: [],
	staleDays: null,
	createdAt: "2026-11-01T00:00:00Z",
};

const sessions: SessionInfo[] = [
	{
		id: "home",
		path: "/s/home.jsonl",
		cwd: "/bots/ada",
		title: "Home",
		firstMessage: "Hello",
		messageCount: 2,
		modified: "2026-11-20T00:00:00Z",
		created: "2026-11-20T00:00:00Z",
		size: 100,
		status: "complete",
	},
	{
		id: "side",
		path: "/s/side.jsonl",
		cwd: "/bots/ada",
		title: "Side chat",
		firstMessage: "Question",
		messageCount: 2,
		modified: "2026-11-21T00:00:00Z",
		created: "2026-11-21T00:00:00Z",
		size: 100,
		status: "complete",
	},
];

let root: Root;
let deleteRpc: ReturnType<typeof vi.fn>;
let closeDeletedSession: ReturnType<typeof vi.fn>;
let originalCloseDeleted: typeof useTabsStore.getState extends () => infer S
	? S extends { closeDeletedSession: infer F }
		? F
		: never
	: never;

function ListedBotChats() {
	const current = useBotsStore(state => state.state.bots[0]);
	return current ? <BotChats bot={current} /> : null;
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
	})) {
		vi.stubGlobal(key, value);
	}
	deleteRpc = vi.fn(async () => undefined);
	Reflect.set(window, "omp", {
		sessions: {
			list: vi.fn(async () => sessions),
			listShared: vi.fn(async () => ({ version: "1.1", sessions })),
			delete: deleteRpc,
			rename: vi.fn(async () => undefined),
			onChanged: () => () => {},
		},
		events: {
			onSessionsChanged: () => () => {},
		},
	});
	resetSessionListFeeds();
	sessionListFeed("global").store.setState({ sessions, isLoading: false, live: true, error: null });
	originalCloseDeleted = useTabsStore.getState().closeDeletedSession;
	closeDeletedSession = vi.fn(async () => true);
	useTabsStore.setState({
		tabs: [
			{
				id: "t-side",
				cwd: "/bots/ada",
				status: "ready",
				kind: "agent",
				sessionPath: "/s/side.jsonl",
				unreadDone: false,
			} satisfies SessionTab,
		],
		closeDeletedSession: closeDeletedSession as unknown as typeof originalCloseDeleted,
	});
	useToastStore.setState({ toasts: [] });
	root = createRoot(globalThis.document.body);
});

afterEach(async () => {
	await act(async () => root.unmount());
	useTabsStore.setState({ tabs: [], closeDeletedSession: originalCloseDeleted });
	useToastStore.setState({ toasts: [] });
	resetSessionListFeeds();
	resetBotsForTest();
	vi.unstubAllGlobals();
});

describe("BotChats delete guard", () => {
	it("refuses to close or delete a tab that became busy after the confirmation dialog opened", async () => {
		await act(async () => {
			root.render(
				<I18nProvider>
					<BotChats bot={bot} />
				</I18nProvider>,
			);
		});
		const home = document.querySelector('[data-bot-chat="home"]');
		expect(home?.querySelector("[data-list-row-title]")?.textContent).toBe(
			translate("bots.chats.homeOf", { name: "Ada" }),
		);
		expect(home?.querySelector("[aria-haspopup=menu]")).toBeNull();
		const sideRow = [...globalThis.document.querySelectorAll(".omp-list-row")].find(row =>
			row.textContent?.includes("Side chat"),
		);
		const menuBtn = sideRow?.querySelector<HTMLButtonElement>("button[aria-haspopup='menu']") ?? null;
		expect(menuBtn).not.toBeNull();
		await act(async () => {
			reactProps<{ onClick: (event: { currentTarget: { getBoundingClientRect: () => DOMRect } }) => void }>(
				menuBtn,
			).onClick({
				currentTarget: {
					getBoundingClientRect: () => ({ left: 0, right: 20, top: 10, bottom: 30 }) as DOMRect,
				},
			});
		});
		const deleteItem = [...globalThis.document.querySelectorAll<HTMLButtonElement>("[role='menu'] button")].find(
			btn => btn.textContent?.includes(translate("bots.chats.delete")),
		);
		expect(deleteItem).toBeDefined();
		await act(async () => {
			reactProps<{ onClick: (event: { altKey: boolean }) => void }>(deleteItem!).onClick({ altKey: false });
		});

		// Simulate the tab starting an active turn AFTER the confirmation dialog opened.
		act(() => {
			useTabsStore.setState(state => ({
				tabs: state.tabs.map(tab => (tab.id === "t-side" ? { ...tab, status: "running" } : tab)),
			}));
		});

		const confirmBtn = [
			...globalThis.document.querySelectorAll<HTMLButtonElement>(
				"[role='alertdialog'] button, [role='dialog'] button",
			),
		].find(btn => btn.textContent?.trim() === translate("bots.chats.delete"));
		expect(confirmBtn).toBeDefined();
		await act(async () => {
			reactProps<{ onClick: () => void }>(confirmBtn!).onClick();
		});

		expect(closeDeletedSession).not.toHaveBeenCalled();
		expect(deleteRpc).not.toHaveBeenCalled();
		expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("bots.chats.running"));
	});
});

it("keeps Home available when the bot has no indexed messages yet", async () => {
	const fresh = { ...bot, folder: "/bots/fresh", home: null, sessions: [] };
	const open = vi.spyOn(useTabsStore.getState(), "openTab").mockResolvedValue("home-tab");
	try {
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotChats bot={fresh} />
				</I18nProvider>,
			),
		);
		const home = document.querySelector('[data-bot-chat="home"] button');
		expect(home).not.toBeNull();
		await act(async () => home?.dispatchEvent(new Event("click", { bubbles: true })));
		expect(open).toHaveBeenCalledWith({
			cwd: fresh.folder,
			localBot: bot.id,
			botHome: { id: bot.id, rotate: false },
		});
	} finally {
		open.mockRestore();
	}
});

it("New chat on a bot with a Home keeps that Home and lists the new chat under it", async () => {
	const open = vi.spyOn(useTabsStore.getState(), "openTab").mockImplementation(async () => {
		// The core adds the new chat beside the Home: `home` stays, the chat joins `sessions`, a tab holds it.
		useTabsStore.setState(state => ({
			tabs: [
				...state.tabs,
				{
					id: "t-new",
					cwd: "/bots/ada",
					status: "ready",
					kind: "agent",
					sessionPath: "momo-pending-abc",
					unreadDone: false,
				} satisfies SessionTab,
			],
		}));
		return "t-new";
	});
	const withNew = { ...bot, sessions: [...bot.sessions, "momo-pending-abc"] };
	try {
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotChats bot={bot} />
				</I18nProvider>,
			),
		);
		const button = document.querySelector("[data-bot-new-chat]");
		await act(async () => button?.dispatchEvent(new Event("click", { bubbles: true })));
		// Neither the stock index nor the ordinary native catalog publishes this bot tab.
		expect(document.querySelectorAll('[data-bot-chat="side"]')).toHaveLength(2);
		expect(open).toHaveBeenCalledWith({ cwd: bot.folder, localBot: bot.id, botHome: { id: bot.id, rotate: true } });
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotChats bot={withNew} />
				</I18nProvider>,
			),
		);
		const rows = [...document.querySelectorAll("[data-bot-chat]")];
		expect(rows[0]?.getAttribute("data-bot-chat")).toBe("home");
		expect(rows[0]?.querySelector("[data-list-row-title]")?.textContent).toBe(
			translate("bots.chats.homeOf", { name: "Ada" }),
		);
		const titles = rows.slice(1).map(row => row.querySelector("[data-list-row-title]")?.textContent);
		expect(titles).toEqual([translate("bots.chats.untitled"), "Side chat"]);
		const confirmed = "thread_abc";
		await act(async () => {
			useTabsStore.setState(state => ({
				tabs: state.tabs.map(tab =>
					tab.id === "t-new" ? { ...tab, sessionPath: confirmed, title: "First prompt" } : tab,
				),
			}));
			root.render(
				<I18nProvider>
					<BotChats bot={{ ...bot, sessions: [...bot.sessions, confirmed] }} />
				</I18nProvider>,
			);
		});
		expect(document.querySelectorAll('[data-bot-chat="side"]')).toHaveLength(2);
		expect(document.body.textContent).toContain("First prompt");
	} finally {
		open.mockRestore();
	}
});

it("Set as home chat makes a chat the bot lists its Home, and the former Home lists as one of its chats", async () => {
	const command = vi.spyOn(useBotsStore.getState(), "command").mockResolvedValue({} as never);
	try {
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotChats bot={bot} />
				</I18nProvider>,
			),
		);
		const sideRow = [...document.querySelectorAll(".omp-list-row")].find(row =>
			row.textContent?.includes("Side chat"),
		);
		const menuBtn = sideRow?.querySelector<HTMLButtonElement>("button[aria-haspopup='menu']") ?? null;
		await act(async () => {
			reactProps<{ onClick: (event: { currentTarget: { getBoundingClientRect: () => DOMRect } }) => void }>(
				menuBtn,
			).onClick({
				currentTarget: { getBoundingClientRect: () => ({ left: 0, right: 20, top: 10, bottom: 30 }) as DOMRect },
			});
		});
		const setHome = [...document.querySelectorAll<HTMLButtonElement>("[role='menu'] button")].find(btn =>
			btn.textContent?.includes(translate("bots.chats.setHome")),
		);
		expect(setHome).toBeDefined();
		await act(async () => {
			reactProps<{ onClick: (event: { altKey: boolean }) => void }>(setHome!).onClick({ altKey: false });
		});
		expect(command).toHaveBeenCalledWith({ action: "update", id: bot.id, home: "/s/side.jsonl" });

		// The host answers with the side chat as Home: it heads the list as the bot's home chat.
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotChats bot={{ ...bot, home: "/s/side.jsonl" }} />
				</I18nProvider>,
			),
		);
		const rows = [...document.querySelectorAll("[data-bot-chat]")];
		expect(rows[0]?.getAttribute("data-bot-chat")).toBe("home");
		expect(rows[0]?.querySelector("[data-list-row-title]")?.textContent).toBe(
			translate("bots.chats.homeOf", { name: "Ada" }),
		);
		expect(rows.slice(1).map(row => row.querySelector("[data-list-row-title]")?.textContent)).toEqual(["Home"]);
	} finally {
		command.mockRestore();
	}
});

it("offers Set as home chat only on a chat the bot lists", async () => {
	await act(async () =>
		root.render(
			<I18nProvider>
				<BotChats bot={{ ...bot, sessions: ["/s/home.jsonl"] }} />
			</I18nProvider>,
		),
	);
	const sideRow = [...document.querySelectorAll(".omp-list-row")].find(row => row.textContent?.includes("Side chat"));
	const menuBtn = sideRow?.querySelector<HTMLButtonElement>("button[aria-haspopup='menu']") ?? null;
	await act(async () => {
		reactProps<{ onClick: (event: { currentTarget: { getBoundingClientRect: () => DOMRect } }) => void }>(
			menuBtn,
		).onClick({
			currentTarget: { getBoundingClientRect: () => ({ left: 0, right: 20, top: 10, bottom: 30 }) as DOMRect },
		});
	});
	const labels = [...document.querySelectorAll("[role='menu'] button")].map(btn => btn.textContent);
	expect(labels.some(label => label?.includes(translate("bots.chats.setHome")))).toBe(false);
});

describe("BotChats row context menu", () => {
	/** A bot chat New chat made and never ran: the registry lists its provisional id, no tab or file holds it. */
	const empty = "momo-pending-0123456789abcdef0123456789abcdef";
	const withEmpty = { ...bot, sessions: [...bot.sessions, empty] };

	async function rightClick(row: Element | null | undefined) {
		const preventDefault = vi.fn();
		await act(async () => {
			reactProps<{ onContextMenu: (event: { clientX: number; clientY: number; preventDefault(): void }) => void }>(
				row ?? null,
			).onContextMenu({ clientX: 40, clientY: 60, preventDefault });
		});
		expect(preventDefault).toHaveBeenCalled();
	}

	const menuItems = () => [...document.querySelectorAll<HTMLButtonElement>("[role='menu'] [role='menuitem']")];
	const item = (label: string) => menuItems().find(each => each.textContent?.includes(label));
	async function choose(label: string) {
		const found = item(label);
		expect(found).toBeDefined();
		await act(async () => {
			reactProps<{ onClick: (event: { altKey: boolean }) => void }>(found ?? null).onClick({ altKey: false });
		});
	}
	const rowOf = (title: string) =>
		[...document.querySelectorAll('[data-bot-chat="side"]')].find(row => row.textContent?.includes(title));

	async function mount(target: Bot) {
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotChats bot={target} />
				</I18nProvider>,
			),
		);
	}

	it("opens on a chat row with the same actions as its ⋯ and opens the chat", async () => {
		const open = vi.spyOn(useTabsStore.getState(), "openTab").mockResolvedValue("t-empty");
		try {
			await mount(withEmpty);
			await rightClick(rowOf(translate("bots.chats.untitled")));
			expect(document.querySelector("[role='menu']")?.getAttribute("aria-label")).toBe(translate("bots.chats.menu"));
			expect(menuItems().map(each => each.textContent)).toEqual([
				translate("bots.chats.openChat"),
				translate("bots.chats.setHome"),
				translate("bots.chats.rename"),
				translate("bots.chats.delete"),
			]);
			await choose(translate("bots.chats.openChat"));
			expect(open).toHaveBeenCalledTimes(1);
			expect(document.querySelector("[role='menu']")).toBeNull();
		} finally {
			open.mockRestore();
		}
	});

	async function confirmDelete() {
		const confirm = [...document.querySelectorAll<HTMLButtonElement>("[role='dialog'] button")].find(
			btn => btn.textContent?.trim() === translate("bots.chats.delete"),
		);
		expect(confirm).toBeDefined();
		await act(async () => confirm?.click());
	}

	it("protects a chat made Home while the deletion dialog was open", async () => {
		await mount(withEmpty);
		await rightClick(rowOf(translate("bots.chats.untitled")));
		await choose(translate("bots.chats.delete"));
		useBotsStore.setState({ state: { bots: [{ ...withEmpty, home: empty }], items: [] } });
		await confirmDelete();
		expect(closeDeletedSession).not.toHaveBeenCalled();
		expect(deleteRpc).not.toHaveBeenCalled();
		expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("bots.chats.homeStays"));
	});

	it("keeps the saved chat if the open tab refuses to close", async () => {
		closeDeletedSession.mockResolvedValue(false);
		await mount(bot);
		await rightClick(rowOf("Side chat"));
		await choose(translate("bots.chats.delete"));
		await confirmDelete();
		expect(closeDeletedSession).toHaveBeenCalledWith("/s/side.jsonl", "t-side", { rejectIfBusy: true });
		expect(deleteRpc).not.toHaveBeenCalled();
		expect(rowOf("Side chat")).toBeDefined();
	});

	it("deletes an empty New chat no tab holds by its id, leaving its owner to the host", async () => {
		await mount(withEmpty);
		await rightClick(rowOf(translate("bots.chats.untitled")));
		await choose(translate("bots.chats.delete"));
		await confirmDelete();
		expect(closeDeletedSession).toHaveBeenCalledWith(empty, undefined, { rejectIfBusy: true });
		expect(deleteRpc).toHaveBeenCalledWith(empty);
		expect(useToastStore.getState().toasts).toEqual([]);
	});

	it.each([undefined, "studio"])(
		"refreshes the bot's own chat registry after deleting an open empty chat on %s",
		async device => {
			const backend = { kind: "provider_cli", provider: "codex" } as const;
			const resumeHandle = { backend, nativeId: empty };
			const tab = {
				id: "empty",
				cwd: bot.folder,
				kind: "agent",
				device,
				sessionPath: empty,
				status: "ready",
				unreadDone: false,
				backend,
				resumeHandle,
			} satisfies SessionTab;
			useTabsStore.setState({ tabs: [tab] });
			closeDeletedSession.mockImplementation(async () => {
				useTabsStore.setState({ tabs: [] });
				return true;
			});
			let removed = false;
			deleteRpc.mockImplementation(async () => {
				removed = true;
			});
			const itemsV2 = vi.fn(async (host: string | null) => ({
				protocol: 2,
				kind: "seed",
				version: removed ? "feed.2" : "feed.1",
				open: [],
				counts: {},
				bots: host === (device ?? null) ? [removed ? bot : withEmpty] : [],
				remote: device && !host ? [{ device, name: "Studio", online: true }] : [],
			}));
			// No push: the deleting window reads the result itself, including the registry the session list omits.
			Reflect.set(window.omp, "bots", { itemsV2, onItemsV2Changed: () => () => {} });
			await act(async () => ensureBots());
			await act(async () =>
				root.render(
					<I18nProvider>
						<ListedBotChats />
					</I18nProvider>,
				),
			);
			await rightClick(rowOf(translate("bots.chats.untitled")));
			await choose(translate("bots.chats.delete"));
			await confirmDelete();
			expect(closeDeletedSession).toHaveBeenCalledWith(empty, tab.id, { rejectIfBusy: true });
			expect(closeDeletedSession).toHaveBeenCalledBefore(deleteRpc);
			expect(deleteRpc).toHaveBeenCalledWith(empty, device, { backend, resumeHandle });
			expect(rowOf(translate("bots.chats.untitled"))).toBeUndefined();
			expect(useBotsStore.getState().state.bots[0]?.sessions).toEqual(bot.sessions);
			expect(document.querySelector('[data-bot-chat="home"]')).not.toBeNull();
		},
	);

	it("keeps the Home: its menu opens it but cannot rename or delete it", async () => {
		const open = vi.spyOn(useTabsStore.getState(), "openTab").mockResolvedValue("home-tab");
		try {
			await mount(bot);
			await rightClick(document.querySelector('[data-bot-chat="home"]'));
			expect(menuItems().map(each => [each.textContent, each.getAttribute("aria-disabled")])).toEqual([
				[translate("bots.chats.openChat"), null],
				[translate("bots.chats.rename"), "true"],
				[translate("bots.chats.delete"), "true"],
			]);
			await choose(translate("bots.chats.delete"));
			expect(document.querySelector("[role='alertdialog'], [role='dialog']")).toBeNull();
			expect(closeDeletedSession).not.toHaveBeenCalled();
			expect(deleteRpc).not.toHaveBeenCalled();
			await choose(translate("bots.chats.openChat"));
			expect(open).toHaveBeenCalledTimes(1);
		} finally {
			open.mockRestore();
		}
	});

	it("opens under a focused row at Shift+F10", async () => {
		await mount(bot);
		const button = rowOf("Side chat")?.querySelector("button");
		const preventDefault = vi.fn();
		await act(async () => {
			reactProps<{
				onKeyDown: (event: {
					key: string;
					shiftKey: boolean;
					currentTarget: { getBoundingClientRect: () => DOMRect };
					preventDefault(): void;
				}) => void;
			}>(button ?? null).onKeyDown({
				key: "F10",
				shiftKey: true,
				currentTarget: { getBoundingClientRect: () => ({ left: 8, bottom: 30 }) as DOMRect },
				preventDefault,
			});
		});
		expect(preventDefault).toHaveBeenCalled();
		expect(item(translate("bots.chats.delete"))).toBeDefined();
	});
});
