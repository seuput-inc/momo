import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import type { Bot } from "../../../shared/bots";
import { codedError } from "../../../shared/ipc-error-codes";
import type { SessionInfo } from "../../../shared/ipc-types";
import { REMOTE_STATE } from "../../dev-harness/fixture-settings";
import { I18nProvider, translate } from "../../lib/i18n";
import { ensureBots, resetBotsForTest, useBotsStore } from "../../stores/bots";
import { useRemoteStore } from "../../stores/remote";
import { resetSessionListFeeds, sessionListFeed } from "../../stores/session-list";
import { type SessionTab, useTabsStore } from "../../stores/tabs";
import { useToastStore } from "../../stores/toast";
import { BotChats } from "./BotChats";
import { botHandoffs, handoff } from "./test-bot-handoffs";
import { isChatBusy } from "./use-bot-chat-delete";
import { previousChats } from "./use-previous-chats";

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

describe("native chat identity during a switch (#881)", () => {
	const first = "thread_first";
	const next = "thread_next";
	const separate = "thread_manual";
	const native = { ...bot, folder: "/bots/native", home: first, sessions: [first, separate] };
	const tab = {
		id: "moving",
		cwd: native.folder,
		kind: "agent",
		status: "starting",
		unreadDone: false,
		sessionPath: first,
		accountId: "one",
	} as const;
	const render = async (target: Bot) => {
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotChats bot={target} />
				</I18nProvider>,
			),
		);
	};
	const titles = () =>
		[...document.querySelectorAll('[data-bot-chat="side"] [data-list-row-title]')].map(row => row.textContent);
	const untitled = () => translate("bots.chats.untitled");
	afterEach(() => {
		act(() => useTabsStore.getState().reset());
	});

	it.each([undefined, "desk"])("keeps Home and independent chats across tab-first changes on %s", async device => {
		const target = { ...native, device };
		const status = (sessionPath: string, accountId: string) =>
			useTabsStore.getState().applyTabStatus({
				...tab,
				tabId: tab.id,
				device,
				sessionPath,
				accountId,
				title: "Notes",
			});
		useTabsStore.setState({
			tabs: [
				{ ...tab, device, stripHidden: true },
				{ ...tab, device, id: "manual", sessionPath: separate, title: "Notes" },
			],
		});
		await render(target);
		expect(titles()).toEqual(["Notes"]);
		act(() => status(next, "two"));
		expect(titles()).toEqual(["Notes", "Notes"]);
		const moved = { ...target, home: next, sessions: [next, separate] };
		await render(moved);
		expect(titles()).toEqual(["Notes"]);
		act(() => status(first, "one"));
		expect(titles()).toEqual(["Notes", "Notes"]);
		await render(target);
		expect(titles()).toEqual(["Notes"]);
		// Two explicitly registered conversations always win over an earlier change on the same tab.
		await render({ ...target, sessions: [first, next, separate] });
		expect(titles()).toEqual(["Notes", untitled()]);
		expect(useTabsStore.getState().tabs.map(t => [t.id, t.stripHidden])).toEqual([
			["moving", true],
			["manual", undefined],
		]);
	});

	it.each([undefined, "desk"])("keeps a side chat while its provisional ID is replaced on %s", async device => {
		const pending = "momo-pending-123";
		const target = { ...native, device, sessions: [first, pending, separate] };
		useTabsStore.setState({ tabs: [{ ...tab, device, sessionPath: pending }] });
		await render(target);
		act(() =>
			useTabsStore
				.getState()
				.applyTabStatus({ ...tab, device, tabId: tab.id, sessionPath: next, title: "Proposal" }),
		);
		expect(titles()).toEqual(["Proposal", untitled(), untitled()]);
		await render({ ...target, sessions: [first, next, separate] });
		expect(titles()).toEqual([untitled(), "Proposal"]);
	});

	it.each([undefined, "desk"])(
		"preserves co-listed provisional and confirmed IDs until the host links them on %s",
		async device => {
			const pending = "momo-pending-switch";
			const manual = "momo-pending-separate";
			const target = { ...native, device, sessions: [first, pending, next, manual] };
			useTabsStore.setState({ tabs: [{ ...tab, device, sessionPath: pending }] });
			await render(target);
			act(() =>
				useTabsStore
					.getState()
					.applyTabStatus({ ...tab, tabId: tab.id, device, sessionPath: next, title: "Confirmed" }),
			);
			expect(titles()).toEqual([untitled(), "Confirmed", untitled()]);
			await render({ ...target, sessions: [first, next, manual], sessionAliases: { [pending]: next } });
			expect(titles()).toEqual([untitled(), "Confirmed"]);
		},
	);

	it.each([undefined, "desk"])(
		"keeps both IDs until Home catches up across a file and a native backend on %s",
		async device => {
			const stock = "/s/stock.jsonl";
			const target = { ...native, device, home: stock, sessions: [stock, separate] };
			useTabsStore.setState({ tabs: [{ ...tab, device, sessionPath: stock, backend: { kind: "omp" } }] });
			await render(target);
			act(() =>
				useTabsStore.getState().applyTabStatus({
					...tab,
					tabId: tab.id,
					device,
					sessionPath: first,
					accountId: "two",
					backend: { kind: "provider_cli", provider: "codex" },
				}),
			);
			expect(titles()).toEqual([untitled(), untitled()]);
			await render({ ...native, device });
			expect(titles()).toEqual([untitled()]);
			act(() =>
				useTabsStore
					.getState()
					.applyTabStatus({ ...tab, tabId: tab.id, device, sessionPath: stock, backend: { kind: "omp" } }),
			);
			expect(titles()).toEqual([untitled(), untitled()]);
			await render(target);
			expect(titles()).toEqual([untitled()]);
		},
	);

	it("does not infer a replacement through a missing path or a file switch", async () => {
		const file = "/s/stock.jsonl";
		const target = { ...native, home: file, sessions: [file, separate] };
		useTabsStore.setState({ tabs: [{ ...tab, sessionPath: file, backend: { kind: "omp" } }] });
		await render(target);
		const change = (sessionPath: string | null, accountId: string, backend: SessionTab["backend"]) =>
			act(() =>
				useTabsStore
					.getState()
					.applyTabStatus({ ...tab, tabId: tab.id, sessionPath, accountId, backend, title: "Live" }),
			);
		const cli = { kind: "provider_cli", provider: "codex" } as const;
		change(null, "two", cli);
		change(first, "two", cli);
		expect(titles()).toEqual(["Live", untitled()]);
		await render(native);
		expect(titles()).toEqual([untitled()]);
		change(null, "one", { kind: "omp" });
		change(file, "one", { kind: "omp" });
		expect(titles()).toEqual(["Live", untitled()]);
		await render(target);
		change("/s/other.jsonl", "one", { kind: "omp" });
		expect(titles()).toEqual(["Live", untitled()]);
	});

	it.each([undefined, "desk"])(
		"uses the host replacement when the feed arrives before its tab on %s",
		async device => {
			const status = { ...tab, device, title: "Notes" };
			useTabsStore.setState({ tabs: [status] });
			const target = { ...native, device, home: next, sessions: [next, separate] };
			await render(target);
			// A host without proof must not hide an independent chat.
			expect(titles()).toEqual(["Notes", untitled()]);
			const moved = { ...target, sessionAliases: { [first]: next } };
			await render(moved);
			expect(titles()).toEqual([untitled()]);
			await render({ ...moved, home: separate });
			expect(titles()).toEqual(["Notes"]);
			act(() =>
				useTabsStore
					.getState()
					.applyTabStatus({ ...tab, tabId: tab.id, device, sessionPath: next, title: "Notes" }),
			);
			expect(titles()).toEqual(["Notes"]);
			const back = { ...native, device, home: separate, sessionAliases: { [next]: first } };
			await render(back);
			expect(titles()).toEqual(["Notes"]);
			act(() =>
				useTabsStore
					.getState()
					.applyTabStatus({ ...tab, tabId: tab.id, device, sessionPath: first, title: "Notes" }),
			);
			expect(titles()).toEqual(["Notes"]);
		},
	);

	it("applies the busy guard to the running ID and only its host-confirmed aliases", () => {
		useBotsStore.setState({ state: { bots: [native], items: [] } });
		useTabsStore.setState({ tabs: [{ ...tab, sessionPath: separate }] });
		useTabsStore
			.getState()
			.applyTabStatus({ ...tab, tabId: tab.id, sessionPath: next, accountId: "two", status: "running" });
		expect(isChatBusy(separate, undefined)).toBe(false);
		expect(isChatBusy(next, undefined)).toBe(true);
		useBotsStore.setState({
			state: { bots: [{ ...native, sessions: [first, next], sessionAliases: { [separate]: next } }], items: [] },
		});
		expect(isChatBusy(separate, undefined)).toBe(true);
		expect(isChatBusy(first, undefined)).toBe(false);
	});

	it("does not merge a new, unstarted chat with an older ID left on the same tab", async () => {
		useTabsStore.setState({ tabs: [{ ...tab, unstarted: true }] });
		await render(native);
		act(() =>
			useTabsStore.getState().applyTabStatus({ ...tab, tabId: tab.id, sessionPath: next, title: "Separate" }),
		);
		expect(titles()).toEqual(["Separate", untitled()]);
	});

	it.each([undefined, "desk"])("keeps the known title of a closed chat on its own device %s", async device => {
		const target = { ...native, device, sessions: [first, separate, next] };
		const closed = { ...tab, device, sessionPath: separate, title: "Release checklist" };
		useTabsStore.setState({ tabs: [], closedTabs: [closed, { ...closed, device: "other", title: "Private" }] });
		await render(target);
		expect(titles()).toEqual([untitled(), "Release checklist"]);
		await render({ ...target, sessions: [first, next], sessionAliases: { [separate]: next } });
		expect(titles()).toEqual(["Release checklist"]);
		expect(useTabsStore.getState().tabs).toEqual([]);
	});
});

async function clickMenuButton(row: Element | null | undefined) {
	const button = row?.querySelector<HTMLButtonElement>("button[aria-haspopup='menu']");
	expect(button).toBeTruthy();
	await act(async () => {
		reactProps<{ onClick: (event: { currentTarget: { getBoundingClientRect: () => DOMRect } }) => void }>(
			button ?? null,
		).onClick({
			currentTarget: { getBoundingClientRect: () => ({ left: 0, right: 20, top: 10, bottom: 30 }) as DOMRect },
		});
	});
}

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
		await clickMenuButton(sideRow);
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
		await clickMenuButton(sideRow);
		const setHome = [...document.querySelectorAll<HTMLButtonElement>("[role='menu'] button")].find(btn =>
			btn.textContent?.includes(translate("bots.chats.setHome")),
		);
		expect(setHome).toBeDefined();
		await act(async () => {
			reactProps<{ onClick: (event: { altKey: boolean }) => void }>(setHome!).onClick({ altKey: false });
		});
		expect(command).toHaveBeenCalledWith({ action: "update", id: bot.id, device: null, home: "/s/side.jsonl" });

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
	await clickMenuButton(sideRow);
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
	function selection(label: string) {
		const found = item(label);
		expect(found).toBeDefined();
		return reactProps<{ onClick(event: { altKey: boolean }): void }>(found ?? null).onClick;
	}
	async function choose(label: string) {
		await act(async () => selection(label)({ altKey: false }));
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

	describe("chat actions during handoff (#881)", () => {
		const old = "/s/before.jsonl";
		const current = "thread_after";
		const backend = { kind: "provider_cli", provider: "codex" } as const;
		const resumeHandle = { backend, nativeId: current };
		function setup(device: string | undefined, phase: "tab" | "feed" | "settled" | "before", title = "Switching") {
			const moved = phase === "tab" || phase === "settled";
			const updated = phase === "feed" || phase === "settled";
			const target = {
				...bot,
				device,
				sessions: [bot.home!, updated ? current : old],
				...(updated && { sessionAliases: { [old]: current } }),
			};
			const tab: SessionTab = {
				id: "switch",
				cwd: bot.folder,
				device,
				kind: "agent",
				status: "ready",
				unreadDone: false,
				title,
				...(moved
					? { sessionPath: current, backend, resumeHandle }
					: { sessionPath: old, backend: { kind: "omp" } }),
			};
			useTabsStore.setState({ tabs: [tab] });
			useBotsStore.setState({ state: { bots: [target], items: [] } });
			return target;
		}
		const chat = () => rowOf("Switching");
		async function ask(row = chat()) {
			await rightClick(row);
			await choose(translate("bots.chats.delete"));
		}
		const field = () => document.querySelector(`input[aria-label="${translate("bots.chats.rename")}"]`);
		async function edit(row = chat()) {
			await rightClick(row);
			await choose(translate("bots.chats.rename"));
			act(() =>
				reactProps<{ onChange: (e: { target: { value: string } }) => void }>(field()).onChange({
					target: { value: "Renamed" },
				}),
			);
		}
		async function save() {
			await act(async () => reactProps<{ onBlur: () => void }>(field()).onBlur());
		}

		const pressRenameKey = async (key: string) => {
			await act(async () =>
				reactProps<{ onKeyDown: (event: { key: string; preventDefault: () => void }) => void }>(field()).onKeyDown({
					key,
					preventDefault: vi.fn(),
				}),
			);
		};

		async function mountBeforeHandoff(device: string | undefined) {
			setup(device, "before");
			await act(async () =>
				root.render(
					<I18nProvider>
						<ListedBotChats />
					</I18nProvider>,
				),
			);
		}

		it.each([undefined, "studio"])("uses registered titles after restart on %s (#882)", async device => {
			useTabsStore.setState({ tabs: [], closedTabs: [] });
			listOnDevice(device, []);
			const target = {
				...bot,
				device,
				sessions: [bot.home!, current, empty],
				sessionTitles: { [current]: "계획 검토" },
			};
			await mount(target);
			expect(rowOf("계획 검토")).toBeDefined();
			expect(rowOf(translate("bots.chats.untitled"))).toBeDefined();
			act(() => listOnDevice(device, [{ ...sessions[1]!, path: old, title: "Previous title" }]));
			await mount({ ...target, sessionAliases: { [old]: current } });
			expect(rowOf("계획 검토")).toBeDefined();
			expect(rowOf("Previous title")).toBeUndefined();
		});

		it.each([undefined, "studio"])("keeps a rejected draft for retry on %s (#882)", async device => {
			await mountBeforeHandoff(device);
			await edit();
			const input = field();
			vi.mocked(window.omp.sessions.rename).mockRejectedValueOnce(new Error("offline"));
			await pressRenameKey("Enter");
			expect(field() === input).toBe(true);
			expect(field()?.getAttribute("value")).toBe("Renamed");
			await pressRenameKey("Enter");
			expect(window.omp.sessions.rename).toHaveBeenCalledTimes(2);
			expect(field()).toBeNull();
		});

		it.each(["menu", "confirmation"])("clears a %s when switching host (#882)", async phase => {
			await mountBeforeHandoff(undefined);
			await rightClick(chat());
			if (phase === "confirmation") await choose(translate("bots.chats.delete"));
			const selector = phase === "menu" ? "[role=menu]" : "[role=dialog]";
			expect(document.querySelector(selector)).toBeTruthy();
			act(() => {
				setup("studio", "before");
			});
			expect(document.querySelector(selector)).toBeNull();
			expect(deleteRpc).not.toHaveBeenCalled();
		});

		for (const trigger of [clickMenuButton, rightClick]) {
			it.each(["openChat", "setHome", "rename", "delete"] as const)(
				`blocks a queued %s from ${trigger.name} when the tab switches first (#882)`,
				async action => {
					const command = vi.spyOn(useBotsStore.getState(), "command").mockResolvedValue({} as never);
					const open = vi.spyOn(useTabsStore.getState(), "openTab").mockResolvedValue("unexpected");
					onTestFinished(() => {
						command.mockRestore();
						open.mockRestore();
					});
					listOnDevice(undefined, [{ ...sessions[1]!, path: old, title: "Switching" }]);
					await mountBeforeHandoff(undefined);
					await trigger(chat());
					const select = selection(translate(`bots.chats.${action}`));
					// A menu click can reach its original callback before React redraws the row.
					await act(async () => {
						setup(undefined, "tab", "Current B");
						select({ altKey: false });
					});
					expect(open).not.toHaveBeenCalled();
					expect(command).not.toHaveBeenCalled();
					expect(field()).toBeNull();
					expect(document.querySelector("[role=dialog]")).toBeNull();
				},
			);
		}

		it("allows a fresh ⋯ rename when the feed reaches B before the tab (#882)", async () => {
			await mount(setup(undefined, "feed"));
			await clickMenuButton(chat());
			await choose(translate("bots.chats.rename"));
			expect(field()?.getAttribute("value")).toBe("Switching");
		});

		it.each(["rename", "delete", "setHome", "confirm"] as const)(
			"refuses a stale %s when the host replaces the registration before the tab updates (#882)",
			async action => {
				const command = vi.spyOn(useBotsStore.getState(), "command").mockResolvedValue({} as never);
				onTestFinished(() => command.mockRestore());
				await mountBeforeHandoff(undefined);
				await rightClick(chat());
				const select = action === "confirm" ? undefined : selection(translate(`bots.chats.${action}`));
				if (!select) await choose(translate("bots.chats.delete"));
				act(() =>
					useBotsStore.setState({ state: { bots: [{ ...bot, sessions: [bot.home!, current] }], items: [] } }),
				);
				// A click may have been dispatched before the menu was redrawn.
				if (select) await act(async () => select({ altKey: false }));
				else await confirmDelete();
				expect.soft(field()).toBeNull();
				expect.soft(document.querySelector("[role=dialog]")).toBeNull();
				expect(command).not.toHaveBeenCalled();
				expect(closeDeletedSession).not.toHaveBeenCalled();
				expect(deleteRpc).not.toHaveBeenCalled();
			},
		);

		it.each([undefined, "studio"])(
			"does not save an untouched title over the new chat title (device=%s, d6 #881)",
			async device => {
				await mountBeforeHandoff(device);
				await rightClick(chat());
				await choose(translate("bots.chats.rename"));
				act(() => {
					setup(device, "settled", "Current B");
				});
				expect(field()?.getAttribute("value")).toBe("Switching");
				await save();
				expect(window.omp.sessions.rename).not.toHaveBeenCalled();
				expect(field()).toBeNull();
				expect(rowOf("Current B")).toBeDefined();
			},
		);

		it.each([undefined, "studio"])(
			"retains a blocked draft for retry after the tab catches up (device=%s, d4 #881)",
			async device => {
				// The previous file is still indexed under a project on this host.
				const prior = { ...sessions[1]!, path: old, device, cwd: "/project", title: "Switching" };
				vi.mocked(window.omp.sessions.listShared).mockResolvedValue({ version: "1.2", sessions: [prior] });
				vi.mocked(window.omp.sessions.list).mockResolvedValue([prior]);
				await mountBeforeHandoff(device);
				await edit();
				const input = field();
				act(() => {
					setup(device, "feed");
				});
				await save();
				expect(window.omp.sessions.rename).not.toHaveBeenCalled();
				expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("rename.failed"));
				expect(field() === input).toBe(true);
				expect(field()?.getAttribute("value")).toBe("Renamed");
				useToastStore.setState({ toasts: [] });
				await save();
				expect(useToastStore.getState().toasts).toEqual([]);
				act(() => {
					setup(device, "settled");
				});
				await pressRenameKey("Enter");
				expect(window.omp.sessions.rename).toHaveBeenCalledExactlyOnceWith(
					current,
					"Renamed",
					...(device ? [device] : []),
				);
				expect(document.querySelectorAll('[data-bot-chat="side"]')).toHaveLength(1);
				expect(field()).toBeNull();
			},
		);

		it("never deletes an independent chat after a missed unstarted status and a resync (review #881)", async () => {
			const a = "thread_unregistered";
			const target = { ...bot, sessions: [bot.home!] };
			const tab = {
				id: "resync",
				cwd: bot.folder,
				status: "ready",
				kind: "agent",
				unreadDone: false,
				title: "Switching",
				sessionPath: a,
			} as const;
			useTabsStore.setState({ tabs: [tab] });
			await mount(target);
			await ask();
			Reflect.set(window.omp, "tabs", { setActive: async () => true });
			await act(async () => {
				await useTabsStore.getState().reconcileTabs({
					resync: true,
					snapshot: {
						pushesBefore: Number.MAX_SAFE_INTEGER,
						listed: [{ ...tab, tabId: tab.id, sessionPath: current }],
					},
				});
			});
			expect(useTabsStore.getState().tabs[0]?.sessionPath).toBe(current);
			await confirmDelete();
			expect.soft(deleteRpc).not.toHaveBeenCalled();
			expect.soft(closeDeletedSession).not.toHaveBeenCalled();
			expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("bots.chats.deleteFailed"));
		});

		it.each(["rename", "delete"])(
			"never redirects a pending %s on a still-open A to a separate B (d10 #881)",
			async action => {
				await mountBeforeHandoff(undefined);
				const previous = useTabsStore.getState().tabs[0]!;
				if (action === "delete") await ask();
				else await edit();
				act(() => {
					setup(undefined, "settled", "Current B");
					useTabsStore.setState(({ tabs }) => ({ tabs: [previous, { ...tabs[0]!, id: "new-b" }] }));
				});
				if (action === "delete") await confirmDelete();
				else await save();
				expect(closeDeletedSession).not.toHaveBeenCalled();
				expect(deleteRpc).not.toHaveBeenCalled();
				expect(window.omp.sessions.rename).not.toHaveBeenCalled();
				expect(useToastStore.getState().toasts.at(-1)?.message).toBe(
					translate(action === "delete" ? "bots.chats.deleteFailed" : "rename.failed"),
				);
			},
		);

		it.each(["existing", "new", "reused"])("rechecks the alias tab after releasing B (%s, d10 #881)", async phase => {
			const target = setup(undefined, "settled");
			const previous: SessionTab = {
				id: phase === "reused" ? "switch" : "previous",
				cwd: bot.folder,
				kind: "agent",
				status: "ready",
				unreadDone: false,
				sessionPath: old,
			};
			if (phase === "existing") useTabsStore.setState(({ tabs }) => ({ tabs: [previous, ...tabs] }));
			await mount(target);
			await ask();
			closeDeletedSession.mockImplementation(async () => {
				useTabsStore.setState({ tabs: [{ ...previous, status: "running" }] });
				return true;
			});
			await confirmDelete();
			expect(closeDeletedSession).toHaveBeenCalledExactlyOnceWith(current, "switch", { rejectIfBusy: true });
			if (phase === "existing") {
				expect(deleteRpc).toHaveBeenCalledExactlyOnceWith(current, undefined, { backend, resumeHandle });
			} else {
				expect(deleteRpc).not.toHaveBeenCalled();
				expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("bots.chats.deleteFailed"));
			}
		});

		it("does not send a rename to a stale alias after returning to A (review #881)", async () => {
			await mount(setup(undefined, "feed"));
			await edit();
			await save();
			expect(window.omp.sessions.rename).not.toHaveBeenCalled();
			expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("rename.failed"));
		});

		it("keeps the bot page input through a confirmed handoff (review #881)", async () => {
			await mount(setup(undefined, "before"));
			await edit();
			const input = field();
			await act(async () => {
				const target = setup(undefined, "settled");
				root.render(
					<I18nProvider>
						<BotChats bot={target} />
					</I18nProvider>,
				);
			});
			expect(field() === input).toBe(true);
			expect(field()?.getAttribute("value")).toBe("Renamed");
			await save();
			expect(window.omp.sessions.rename).toHaveBeenCalledExactlyOnceWith(current, "Renamed");
		});

		it.each(["before", "during"])(
			"rechecks the registration if the tab disappears %s release (#881)",
			async phase => {
				await mount(setup(undefined, "settled"));
				await ask();
				if (phase === "before") act(() => useTabsStore.setState({ tabs: [] }));
				else
					closeDeletedSession.mockImplementation(async () => {
						setup(undefined, "before");
						useTabsStore.setState({ tabs: [] });
						return true;
					});
				await confirmDelete();
				if (phase === "before") {
					expect(deleteRpc.mock.calls).toEqual([[current]]);
					expect(useToastStore.getState().toasts).toEqual([]);
				} else {
					expect(deleteRpc).not.toHaveBeenCalled();
					expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("bots.chats.deleteFailed"));
				}
			},
		);

		for (const device of [undefined, "studio"]) {
			it.each(
				[true, false].flatMap(registered =>
					[false, true].flatMap(unrelated =>
						["closed", "session_running", "refused", "reused"].map(phase => ({ registered, unrelated, phase })),
					),
				),
			)(
				`keeps dev chat actions on ${device ?? "local"} ($phase, registered=$registered, unrelated=$unrelated, d12 #881)`,
				async ({ registered, unrelated, phase }) => {
					const file = { ...sessions[1]!, device };
					const target = {
						...bot,
						device,
						sessions: registered ? bot.sessions : [bot.home!],
						sessionAliases: unrelated ? { "/s/earlier-home.jsonl": bot.home! } : undefined,
					};
					listOnDevice(device, [file]);
					useTabsStore.setState(({ tabs }) => ({ tabs: tabs.map(tab => ({ ...tab, device })) }));
					useBotsStore.setState({ state: { bots: [target], items: [] } });
					const command = vi.spyOn(useBotsStore.getState(), "command").mockResolvedValue({} as never);
					onTestFinished(() => command.mockRestore());
					await mount(target);
					await edit(rowOf(file.title!));
					await save();
					const host = device ? [device] : [];
					expect(window.omp.sessions.rename).toHaveBeenCalledExactlyOnceWith(file.path, "Renamed", ...host);
					act(() => listOnDevice(device, [{ ...file, title: "Renamed" }]));
					await rightClick(rowOf("Renamed"));
					const home = translate("bots.chats.setHome");
					expect(menuItems().map(each => each.textContent)).toEqual([
						translate("bots.chats.openChat"),
						...(registered ? [home] : []),
						translate("bots.chats.rename"),
						translate("bots.chats.delete"),
					]);
					if (registered) {
						await choose(home);
						expect(command).toHaveBeenCalledExactlyOnceWith({
							action: "update",
							id: bot.id,
							device: device ?? null,
							home: file.path,
						});
						await rightClick(rowOf("Renamed"));
					} else expect(command).not.toHaveBeenCalled();
					await choose(translate("bots.chats.delete"));
					const dialog = document.querySelector('[role="dialog"]');
					expect(dialog?.querySelector("h2")?.textContent).toBe(translate("bots.chats.deleteTitle"));
					expect(dialog?.querySelector(".omp-dialog-body")?.textContent).toBe(
						translate("bots.chats.deleteMessage", { title: "Renamed" }),
					);
					if (phase === "closed") act(() => useTabsStore.setState({ tabs: [] }));
					else if (phase === "reused")
						act(() =>
							useTabsStore.setState(({ tabs }) => ({
								tabs: tabs.map(tab => ({
									...tab,
									sessionId: "C",
									sessionPath: "/s/C.jsonl",
									status: "running",
								})),
							})),
						);
					else if (phase === "refused") closeDeletedSession.mockResolvedValueOnce(false);
					else deleteRpc.mockRejectedValueOnce(codedError("session_running", "Session is currently running"));
					await confirmDelete();
					expect
						.soft(closeDeletedSession)
						.toHaveBeenCalledExactlyOnceWith(
							file.path,
							phase === "closed" || phase === "reused" ? undefined : "t-side",
							{
								rejectIfBusy: true,
							},
						);
					if (phase === "reused") expect(useTabsStore.getState().tabs[0]?.sessionPath).toBe("/s/C.jsonl");
					expect(deleteRpc.mock.calls).toEqual(phase === "refused" ? [] : [[file.path, ...host]]);
					const toasts = useToastStore.getState().toasts;
					if (phase !== "session_running") expect(toasts).toEqual([]);
					else
						expect(toasts).toMatchObject([
							{
								variant: "error",
								title: translate("bots.chats.deleteFailed"),
								message: translate("ipcError.session_running"),
							},
						]);
				},
			);
			it(`keeps actions on the unregistered file after its tab is reused on ${device ?? "local"}`, async () => {
				const target = { ...bot, device, sessions: [bot.home!] };
				const file = sessions[1]!;
				const tab = {
					id: "reuse",
					cwd: bot.folder,
					device,
					kind: "agent",
					status: "ready",
					unreadDone: false,
					sessionPath: file.path,
				} as const;
				useTabsStore.setState({ tabs: [tab] });
				await mount(target);
				act(() =>
					useTabsStore
						.getState()
						.applyTabStatus({ ...tab, tabId: tab.id, sessionPath: current, title: "Switching" }),
				);
				expect(chat()).toBeDefined();
				const oldRow = () => rowOf(file.title!);
				expect(oldRow()).toBeDefined();
				await edit(oldRow());
				await save();
				expect(window.omp.sessions.rename).toHaveBeenCalledExactlyOnceWith(
					file.path,
					"Renamed",
					...(device ? [device] : []),
				);
				await ask(rowOf("Renamed") ?? oldRow());
				await confirmDelete();
				expect(closeDeletedSession).toHaveBeenCalledExactlyOnceWith(file.path, undefined, { rejectIfBusy: true });
				expect(deleteRpc.mock.calls).toEqual([[file.path, ...(device ? [device] : [])]]);
			});
			it(`keeps a confirmation on A when a replacement tab opens on ${device ?? "local"} (d11 #881)`, async () => {
				await mount(setup(device, "before"));
				await ask();
				expect(document.querySelector('[role="dialog"]')?.textContent).toContain("Switching");
				act(() => {
					setup(device, "settled", "Current B");
					useTabsStore.setState(({ tabs }) => ({
						tabs: tabs.map(tab => ({ ...tab, id: "replacement" })),
					}));
				});
				await confirmDelete();
				expect.soft(closeDeletedSession).not.toHaveBeenCalled();
				expect(deleteRpc).not.toHaveBeenCalled();
				expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("bots.chats.deleteFailed"));
			});

			it.each(["delete", "rename", "setHome"] as const)(
				`does not redirect a stale %s menu to B on ${device ?? "local"} (d11 #881)`,
				async action => {
					const command = vi.spyOn(useBotsStore.getState(), "command").mockResolvedValue({} as never);
					onTestFinished(() => command.mockRestore());
					const a = { ...sessions[1]!, device, path: old, title: "Switching" };
					listOnDevice(device, [a]);
					await mount(setup(device, "before"));
					await rightClick(chat());
					// A feed push can reach the store before the menu's owner has rendered B.
					act(() => {
						setup(device, "settled", "Current B");
					});
					await choose(translate(`bots.chats.${action}`));
					if (action === "rename") expect.soft(field()).toBeNull();
					if (action === "delete")
						expect.soft(document.querySelector('[role="dialog"]')?.textContent).toBeUndefined();
					expect.soft(window.omp.sessions.rename).not.toHaveBeenCalled();
					expect.soft(command).not.toHaveBeenCalled();
					const failure = {
						rename: "rename.failed",
						delete: "bots.chats.deleteFailed",
						setHome: "bots.chats.setHomeFailed",
					} as const;
					expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate(failure[action]));
					expect.soft(closeDeletedSession).not.toHaveBeenCalled();
					expect(deleteRpc).not.toHaveBeenCalled();
				},
			);

			it(`keeps the draft on A if the editor still shows A on ${device ?? "local"} (d11 #881)`, async () => {
				listOnDevice(device, [{ ...sessions[1]!, device, path: old, title: "Switching" }]);
				await mount(setup(device, "before"));
				await edit();
				act(() => {
					setup(device, "settled", "Current B");
				});
				await save();
				expect(window.omp.sessions.rename).not.toHaveBeenCalled();
				expect(field()?.getAttribute("value")).toBe("Renamed");
				expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("rename.failed"));
			});

			it.each(["closed", "alias removed", "B removed", "busy"] as const)(
				`rechecks registered B after the tab closes (%s) on ${device ?? "local"} (d11 #881)`,
				async phase => {
					const initial = setup(device, "before", "Saved B");
					const target = {
						...initial,
						sessionAliases: phase === "closed" ? undefined : { "/s/previous.jsonl": old },
					};
					useBotsStore.setState({ state: { bots: [target], items: [] } });
					await mount(target);
					await ask(rowOf("Saved B"));
					expect(document.querySelector('[role="dialog"]')?.textContent).toContain("Saved B");
					act(() => {
						const updated =
							phase === "B removed" ? { ...initial, sessions: [initial.home!, "/s/previous.jsonl"] } : initial;
						useBotsStore.setState({ state: { bots: [updated], items: [] } });
						useTabsStore.setState(({ tabs }) => ({
							tabs: phase === "busy" ? tabs.map(tab => ({ ...tab, id: "running", status: "running" })) : [],
						}));
					});
					await confirmDelete();
					if (phase === "closed" || phase === "alias removed") {
						expect(deleteRpc.mock.calls).toEqual([device ? [old, device] : [old]]);
						expect(useToastStore.getState().toasts).toEqual([]);
					} else {
						expect(closeDeletedSession).not.toHaveBeenCalled();
						expect(deleteRpc).not.toHaveBeenCalled();
					}
				},
			);

			it(`reports a refused tab close on ${device ?? "local"}`, async () => {
				await mount(setup(device, "settled"));
				await ask();
				closeDeletedSession.mockResolvedValue(false);
				await confirmDelete();
				expect(deleteRpc).not.toHaveBeenCalled();
				expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("bots.chats.deleteFailed"));
			});

			it.each(["home", "busy", "redirected"] as const)(
				`does not delete when the conversation becomes %s during release on ${device ?? "local"}`,
				async phase => {
					await mount(setup(device, "settled"));
					await ask();
					closeDeletedSession.mockImplementation(async () => {
						const target = setup(device, "settled");
						if (phase === "busy")
							useTabsStore.setState(({ tabs }) => ({ tabs: tabs.map(tab => ({ ...tab, status: "running" })) }));
						else {
							useTabsStore.setState({ tabs: [] });
							useBotsStore.setState({
								state: {
									bots: [
										phase === "home"
											? { ...target, home: current }
											: {
													...target,
													sessions: ["thread_other"],
													sessionAliases: { [current]: "thread_other" },
												},
									],
									items: [],
								},
							});
						}
						return true;
					});
					await confirmDelete();
					expect(closeDeletedSession).toHaveBeenCalledWith(current, "switch", { rejectIfBusy: true });
					expect(deleteRpc).not.toHaveBeenCalled();
				},
			);

			it(`does not send a previous native handle with a new ID on ${device ?? "local"}`, async () => {
				const target = setup(device, "tab");
				useTabsStore.setState(({ tabs }) => ({
					tabs: tabs.map(tab => ({ ...tab, resumeHandle: { backend, nativeId: "thread_previous" } })),
				}));
				await mount(target);
				await ask();
				await confirmDelete();
				expect(deleteRpc.mock.calls).toEqual([[current, ...(device ? [device] : [])]]);
			});

			it.each(botHandoffs)(
				`targets only the displayed chat for rename, home and delete ($phase, aliases=$aliases, ${device ?? "local"})`,
				async state => {
					const { tab, target, owner, apply } = handoff({ ...bot, device }, state);
					const { live, listed, blocked } = state;
					apply();
					const command = vi.spyOn(useBotsStore.getState(), "command").mockResolvedValue({} as never);
					try {
						await mount(target);
						await rightClick(chat());
						const home = translate("bots.chats.setHome");
						if (live === listed || blocked) await choose(home);
						else expect(item(home)).toBeUndefined();
						if (live === listed)
							expect(command).toHaveBeenCalledExactlyOnceWith({
								action: "update",
								id: bot.id,
								device: device ?? null,
								home: live,
							});
						else expect(command).not.toHaveBeenCalled();
						if (blocked)
							expect(useToastStore.getState().toasts.at(-1)?.message).toBe(
								translate("bots.chats.setHomeFailed"),
							);
						await edit();
						await save();
						if (blocked) {
							expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("rename.failed"));
							expect(field()?.getAttribute("value")).toBe("Renamed");
							await pressRenameKey("Escape");
							expect(field()).toBeNull();
						}
						await ask();
						if (blocked) {
							expect(window.omp.sessions.rename).not.toHaveBeenCalled();
							expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("bots.chats.deleteFailed"));
							expect(closeDeletedSession).not.toHaveBeenCalled();
							expect(deleteRpc).not.toHaveBeenCalled();
						} else {
							expect(window.omp.sessions.rename).toHaveBeenCalledExactlyOnceWith(
								live,
								"Renamed",
								...(device ? [device] : []),
							);
							await confirmDelete();
							expect(closeDeletedSession).toHaveBeenCalledExactlyOnceWith(live, tab.id, { rejectIfBusy: true });
							expect(deleteRpc.mock.calls).toEqual([[live, device, owner]]);
						}
					} finally {
						command.mockRestore();
					}
				},
			);
			it.each(["tab", "feed", "settled", "busy", "unknown", "unrelated", "home", "blank"] as const)(
				`rechecks %s at confirmation on ${device ?? "local"}`,
				async phase => {
					await mount(setup(device, "before"));
					await ask();
					act(() => {
						const target = setup(device, phase === "feed" ? "feed" : phase === "tab" ? "tab" : "settled");
						if (phase === "unknown" || phase === "unrelated") {
							useBotsStore.setState({ state: { bots: [{ ...target, sessionAliases: undefined }], items: [] } });
							if (phase === "unknown") useTabsStore.setState({ tabs: [] });
						}
						if (phase === "busy")
							useTabsStore.setState(({ tabs }) => ({ tabs: tabs.map(tab => ({ ...tab, status: "running" })) }));
						if (phase === "home")
							useBotsStore.setState({ state: { bots: [{ ...target, home: current }], items: [] } });
						if (phase === "blank")
							useTabsStore.setState(({ tabs }) => ({
								tabs: tabs.map(tab => ({ ...tab, sessionPath: undefined })),
							}));
					});
					await confirmDelete();
					expect.soft(closeDeletedSession).not.toHaveBeenCalled();
					expect(deleteRpc).not.toHaveBeenCalled();
				},
			);
		}
	});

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

	function listOnDevice(device: string | undefined, listing: SessionInfo[]) {
		vi.mocked(window.omp.sessions.listShared).mockResolvedValue({ version: "2.1", sessions: listing });
		vi.mocked(window.omp.sessions.list).mockResolvedValue(listing);
		sessionListFeed("global", device).store.setState({ sessions: listing });
	}

	it("resolves live tabs once across 50 bot chat rows on a status change (#881)", async () => {
		const rows = Array.from({ length: 50 }, (_, i) => ({
			...sessions[1]!,
			id: String(i),
			path: `/s/${i}.jsonl`,
			title: `Chat [${i}]`,
		}));
		const target = {
			...bot,
			home: rows[0]!.path,
			sessions: rows.map(row => row.path),
			sessionAliases: { "/s/old.jsonl": rows[1]!.path },
		};
		listOnDevice(undefined, rows);
		const tabs = rows.slice(0, 10).map(row => ({
			...useTabsStore.getState().tabs[0]!,
			id: row.id,
			sessionPath: row.path,
		}));
		const read = vi.fn(() => "/s/old.jsonl");
		Object.defineProperty(tabs[1]!, "sessionPath", { get: read });
		useTabsStore.setState({ tabs });
		useBotsStore.setState({ state: { bots: [target], items: [] } });
		await mount(target);
		read.mockClear();
		act(() => useTabsStore.setState({ tabs: tabs.map((tab, i) => (i === 2 ? { ...tab, status: "running" } : tab)) }));
		expect(rowOf("Chat [1]")?.textContent).toContain(translate("bots.chats.open"));
		expect(rowOf("Chat [2]")?.textContent).toContain(translate("bots.chats.replying"));
		expect(read.mock.calls.length).toBeLessThan(rows.length);
	});

	it.each([undefined, "studio"])("hides unavailable native history on %s (d8 #881)", async device => {
		const owned = "momo-journal:codex:owned";
		listOnDevice(device, [
			...sessions.map(row => ({ ...row, device })),
			{ ...sessions[1]!, device, path: owned, catalogHistory: true, botChatId: bot.id },
		]);
		const current = sessions[1]!.path;
		for (const old of ["thread_old", "momo-journal:codex:unlisted", owned]) {
			await mount({ ...bot, device, sessionAliases: { [old]: current } });
			await rightClick(rowOf("Side chat"));
			expect(item(translate("bots.chats.rename"))).toBeDefined();
			expect(item(translate("bots.chats.previous"))).toBeUndefined();
		}
	});

	it.each([undefined, "studio", "late-windows"])(
		"keeps the previous chat searchable by title on %s (#881)",
		async device => {
			const windows = device === "late-windows";
			if (windows) document.documentElement.dataset.platform = "darwin";
			const path = windows ? String.raw`\\server\share\earlier.jsonl` : "/s/earlier.jsonl";
			const prior = { ...sessions[1]!, device, path, title: "Older notes" };
			const listing = [prior, ...sessions.map(row => ({ ...row, device }))];
			listOnDevice(device, listing);
			const messages = vi.fn(async () => []);
			Reflect.set(window.omp.sessions, "messages", messages);
			useTabsStore.setState({ tabs: [] });
			const alias = windows ? "//server/share/earlier.jsonl" : prior.path;
			await mount({ ...bot, device, sessionAliases: { [alias]: sessions[1]!.path } });
			expect(rowOf("Side chat")).toBeDefined();
			if (!windows) expect(rowOf("Older notes")).toBeUndefined();
			const input = document.querySelector("input")!;
			await act(async () =>
				reactProps<{ onChange: (event: unknown) => void }>(input).onChange({
					target: { value: "Older" },
					currentTarget: { value: "Older" },
				}),
			);
			if (windows) {
				expect(document.querySelector("[data-previous-chat]")).toBeNull();
				onTestFinished(() => {
					useRemoteStore.getState().reset();
				});
				act(() =>
					useRemoteStore.getState().apply({
						...REMOTE_STATE,
						hosts: [{ deviceId: device, name: "Studio", platform: "win32", state: "online" }],
					}),
				);
			}
			const hit = document.querySelector<HTMLElement>("[data-previous-chat] button");
			expect(hit?.textContent).toContain("Older notes");
			expect(hit?.closest("[data-previous-chat]")?.textContent).toContain(translate("bots.chats.previous"));
			await act(async () => hit!.click());
			await act(() => vi.dynamicImportSettled());
			expect(messages).toHaveBeenCalledExactlyOnceWith(prior.path, device);
			expect(document.querySelector("[data-board-peek-sheet]")?.textContent).toContain(
				translate("bots.chats.noHistory"),
			);
		},
	);

	it.each([undefined, "studio"])(
		"reads each previous Home chat without opening a tab on %s (d7 #881)",
		async device => {
			const messages = vi.fn(async () => []);
			Reflect.set(window.omp.sessions, "messages", messages);
			const target = {
				...bot,
				device,
				sessionAliases: {
					"/s/earlier.jsonl": bot.home!,
					"momo-journal:codex:old": bot.home!,
					thread_unavailable: bot.home!,
					"momo-journal:codex:unlisted": bot.home!,
				},
			};
			const history = [
				{ ...sessions[1]!, device, path: "/s/earlier.jsonl", title: "Older notes" },
				{ ...sessions[1]!, device, path: "momo-journal:codex:old", title: "Notes in May", catalogHistory: true },
			];
			const listing = [...sessions.map(row => ({ ...row, device })), ...history];
			listOnDevice(device, listing);
			const open = vi.spyOn(useTabsStore.getState(), "openTab").mockResolvedValue("unexpected");
			const tabs = useTabsStore.getState().tabs;
			onTestFinished(() => open.mockRestore());
			document.documentElement.dataset.platform = "web";
			Reflect.set(window, "history", {
				pushState: vi.fn(),
				back: () => window.dispatchEvent(new Event("popstate")),
			});
			await mount(target);
			const menu = document.querySelector<HTMLElement>('[data-bot-chat="home"] [data-sidebar-row-menu]');
			expect(menu).toBeTruthy();
			Object.assign(menu!, { getBoundingClientRect: () => ({ left: 30, bottom: 50 }) });
			await act(async () => menu!.click());
			await choose(translate("bots.chats.previous"));
			expect(messages).not.toHaveBeenCalled();
			const choices = [...document.querySelectorAll<HTMLElement>('[role="dialog"] .omp-list-row')];
			expect(choices).toHaveLength(2);
			await act(async () =>
				choices
					.find(row => row.textContent?.includes("Notes in May"))!
					.querySelector("button")!
					.click(),
			);
			await act(() => vi.dynamicImportSettled());
			expect(messages).toHaveBeenCalledExactlyOnceWith(history[1]!.path, device);
			expect(document.querySelector("[data-board-open], [data-board-send]")).toBeNull();
			expect(window.omp.sessions.rename).not.toHaveBeenCalled();
			expect(deleteRpc).not.toHaveBeenCalled();
			expect(open).not.toHaveBeenCalled();
			expect(useTabsStore.getState().tabs).toBe(tabs);
		},
	);

	it.each([undefined, "studio"])(
		"deletes only B and shows A after the host removes the alias on %s (d7 #881)",
		async device => {
			const prior = { ...sessions[1]!, device, path: "/s/earlier.jsonl", title: "Older notes" };
			const listing = [...sessions.map(row => ({ ...row, device })), prior];
			listOnDevice(device, listing);
			const target = { ...bot, device, sessionAliases: { [prior.path]: sessions[1]!.path } };
			useTabsStore.setState({ tabs: [] });
			useBotsStore.setState({ state: { bots: [target], items: [] } });
			await mount(target);
			expect(rowOf("Older notes")).toBeUndefined();
			await rightClick(rowOf("Side chat"));
			expect(item(translate("bots.chats.previous"))).toBeDefined();
			await choose(translate("bots.chats.delete"));
			await confirmDelete();
			expect(deleteRpc.mock.calls).toEqual([device ? [sessions[1]!.path, device] : [sessions[1]!.path]]);
			await mount({ ...bot, device, sessions: [bot.home!] });
			await rightClick(rowOf("Older notes"));
			expect(item(translate("bots.chats.previous"))).toBeUndefined();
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

it("indexes previous chats once per device listing across bots and queries (#881)", () => {
	const rows = Array.from({ length: 2500 }, (_, i) => ({ ...sessions[1]!, path: `/s/old${i}.jsonl` }));
	const bots = Array.from({ length: 20 }, (_, i) => ({
		...bot,
		id: String(i),
		sessionAliases: { [rows[i]!.path]: bot.home! },
	}));
	const read = vi.fn(() => "/s/old2000.jsonl");
	Object.defineProperty(rows[2000]!, "path", { get: read });
	for (const owner of [...bots, ...bots]) expect(previousChats(owner, rows)[0]?.session).toBe(rows[Number(owner.id)]);
	expect(read).toHaveBeenCalledTimes(1);
	const updated = { ...rows[0]!, title: "Changed" };
	expect(previousChats(bots[0]!, [updated])[0]?.title).toBe("Changed");
});

it("reads an uppercase Windows JSONL alias by its listed spelling (#881)", () => {
	const row = { ...sessions[1]!, path: "D:\\Sessions\\A.JSONL" };
	const owner = { ...bot, sessionAliases: { "d:/sessions/a.jsonl": bot.home! } };
	expect(previousChats(owner, [row])[0]?.path).toBe(row.path);
});
