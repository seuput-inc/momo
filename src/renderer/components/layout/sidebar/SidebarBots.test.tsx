/**
 * The sidebar's Bots section: a bot's row says its second line and unfolds to its chats, the options re-sort it, and
 * its menu deletes it through the core after asking.
 */
import type { DndContextProps } from "@dnd-kit/core";
import { parseHTML } from "linkedom";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Bot, BotDeletePreview, BotsState } from "../../../../shared/bots";
import type { RemoteState } from "../../../../shared/ipc-types";
import { I18nProvider, loadLocale, setLanguageOverride } from "../../../lib/i18n";
import { resetSnapshotsForTest, snapshots } from "../../../lib/snapshot-cache";
import { listedBots, useBotsStore } from "../../../stores/bots";
import { useBotsView } from "../../../stores/bots-view";
import { useRemoteStore } from "../../../stores/remote";
import { useTabsStore } from "../../../stores/tabs";
import { useToastStore } from "../../../stores/toast";
import { BotDialogs } from "../../bots/BotDialogs";
import { openBotDialog, useBotDialogs } from "../../bots/bot-launch";
import { type BotFacts, botFacts } from "../../bots/bot-view";
import { type SidebarBotEntry, SidebarBots } from "./SidebarBots";

// The drag context's handlers, and every pointer press dnd-kit's own row listener received, to drive a drop here.
const dnd = vi.hoisted(() => ({ props: null as DndContextProps | null, pressed: [] as string[] }));
vi.mock("@dnd-kit/core", async importOriginal => {
	const actual = await importOriginal<typeof import("@dnd-kit/core")>();
	return {
		...actual,
		DndContext: (props: DndContextProps) => {
			dnd.props = props;
			return createElement(actual.DndContext, props);
		},
	};
});
vi.mock("@dnd-kit/sortable", async importOriginal => {
	const actual = await importOriginal<typeof import("@dnd-kit/sortable")>();
	return {
		...actual,
		useSortable: (args: Parameters<typeof actual.useSortable>[0]) => {
			const sortable = actual.useSortable(args);
			const down = sortable.listeners?.onPointerDown as ((event: unknown) => void) | undefined;
			return {
				...sortable,
				listeners: {
					...sortable.listeners,
					onPointerDown: (event: unknown) => {
						dnd.pressed.push(String(args.id));
						down?.(event);
					},
				},
			};
		},
	};
});

const { document, window, Event, CustomEvent, HTMLElement, Node, MouseEvent } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.CustomEvent = CustomEvent;
globals.MouseEvent = MouseEvent ?? Event;
globals.HTMLElement = HTMLElement;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;
globals.requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);
const elementPrototype = HTMLElement.prototype as unknown as Record<string, unknown>;
if (typeof elementPrototype.focus !== "function") elementPrototype.focus = () => {};

const bot = (id: string, name: string, over: Partial<Bot> = {}): Bot => ({
	id,
	name,
	folder: `/b/${id}`,
	home: null,
	sessions: [],
	paused: false,
	model: null,
	autoApprove: false,
	reach: [],
	staleDays: 7,
	lookAround: null,
	tidy: null,
	quiet: [],
	createdAt: "2026-11-01T00:00:00.000Z",
	...over,
});

const command = vi.fn(async (_request: unknown): Promise<BotsState> => ({ bots: [], items: [] }));
const deletePreview = vi.fn<(request: { id: string }) => Promise<BotDeletePreview>>();
Reflect.set(window, "omp", {
	bots: {
		command,
		deletePreview,
		itemsV2: async () => ({ protocol: 2, kind: "seed", version: "desk.1", open: [], counts: {}, bots: [] }),
		onItemsV2Changed: () => () => {},
	},
});

let container: HTMLElement;
let root: Root;

async function render(entries: SidebarBotEntry[]): Promise<void> {
	await act(async () => {
		root.render(
			<I18nProvider>
				<SidebarBots entries={entries} filtering={false} />
				<BotDialogs />
			</I18nProvider>,
		);
	});
}

async function click(target: Element | null | undefined, event = "click"): Promise<void> {
	if (!target) throw new Error(`no target for ${event}`);
	await act(async () => {
		target.dispatchEvent(new Event(event, { bubbles: true, cancelable: true }));
	});
}

const entry = (value: Bot, facts: BotFacts, chats = 0): SidebarBotEntry => ({
	bot: value,
	facts,
	chats: chats > 0 ? <div data-test-chat>chat of {value.name}</div> : null,
	chatCount: chats,
	current: false,
});

beforeEach(() => {
	const saved = new Map<string, string>();
	vi.stubGlobal("localStorage", {
		get length() {
			return saved.size;
		},
		key: (i: number) => [...saved.keys()][i] ?? null,
		getItem: (key: string) => saved.get(key) ?? null,
		setItem: (key: string, value: string) => saved.set(key, value),
		removeItem: (key: string) => saved.delete(key),
	});
	resetSnapshotsForTest();
	container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container as unknown as Element);
	command.mockClear();
	deletePreview.mockReset();
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	for (const node of [...document.body.childNodes]) node.remove();
	useBotsView.getState().reset();
	useBotsStore.getState().reset();
	useRemoteStore.getState().reset();
	useBotDialogs.getState().close();
	useToastStore.setState({ toasts: [] });
	setLanguageOverride(null);
	vi.unstubAllGlobals();
	resetSnapshotsForTest();
});

describe("SidebarBots", () => {
	it.each([
		[false, false],
		[true, false],
		[false, true],
		[true, true],
	])("requests the same host-owned Home after switching and closing, mobile=%s paired=%s", async (mobile, paired) => {
		const web = await import("../../../web/runtime");
		const surface = vi.spyOn(web, "webRuntime");
		if (mobile) surface.mockReturnValue({} as ReturnType<typeof web.webRuntime>);
		const target = bot("ada", "Ada", { home: null, ...(paired ? { device: "studio" } : {}) });
		if (paired)
			useRemoteStore.setState({
				state: {
					...useRemoteStore.getState().state,
					hosts: [{ deviceId: "studio", state: "online" }],
				} as RemoteState,
			});
		useBotsStore.setState({ state: { bots: [target], items: [] } });
		const open = vi.spyOn(useTabsStore.getState(), "openTab").mockResolvedValue("same");
		try {
			await render([entry(target, botFacts(target, [], 0))]);
			const row = container.querySelector('[data-bot-row="ada"]');
			await click(row);
			useTabsStore.setState({ activeTabId: "elsewhere" });
			await click(row);
			useTabsStore.setState({ tabs: [] });
			await click(row);
			await click(container.querySelector("[data-sidebar-bots-toggle]"));
			await click(container.querySelector("[data-bot-faces] button"));
			expect(open.mock.calls.map(([arg]) => arg)).toEqual(
				Array(4).fill({
					cwd: target.folder,
					botHome: { id: "ada", rotate: false },
					...(paired ? { device: "studio" } : mobile ? {} : { localBot: "ada" }),
				}),
			);
		} finally {
			open.mockRestore();
			surface.mockRestore();
			useTabsStore.setState({ activeTabId: null });
		}
	});

	it("makes every bot row draggable and moves a paired host's bot apart from a local one with the same id", async () => {
		const here = bot("same", "Here");
		const there = bot("same", "There", { device: "studio" });
		const other = bot("o", "Other");
		useBotsStore.setState({ state: { bots: [here, there, other], items: [] } });
		await act(async () => {
			useBotsView.getState().setSort("name");
		});
		await render([
			entry(here, botFacts(here, [], 0)),
			entry(there, botFacts(there, [], 0)),
			entry(other, botFacts(other, [], 0)),
		]);
		const keys = () =>
			[...container.querySelectorAll("[data-bot-order-key]")].map(row => row.getAttribute("data-bot-order-key"));
		// Every row sits in a sortable wrapper (dnd-kit's), keyed by its host and id.
		expect(keys()).toEqual(["same", "o", "studio\0same"]);
		expect(container.querySelectorAll("[data-bot-lane] [data-bot-order-key]").length).toBe(3);
		// Alt+↓ on the local "same" moves it alone, switches to Manual and keeps keys, never bare ids twice.
		const row = container.querySelector('[data-bot-order-key="same"] [data-bot-row="same"]');
		await act(async () => {
			row?.dispatchEvent(
				Object.assign(new Event("keydown", { bubbles: true, cancelable: true }), {
					key: "ArrowDown",
					altKey: true,
				}),
			);
		});
		expect(useBotsView.getState().sort).toBe("manual");
		expect(useBotsView.getState().order).toEqual(["o", "same", "studio\0same"]);
		expect(keys()).toEqual(["o", "same", "studio\0same"]);
	});

	it("draws no age on a bot row, only its working arc and activity", async () => {
		const ada = bot("a", "Ada");
		useBotsStore.setState({ state: { bots: [ada], items: [] } });
		const facts = botFacts(ada, [], 0, true);
		await render([entry(ada, { ...facts, latest: "2026-11-01T00:00:00.000Z" })]);
		const row = container.querySelector('[data-bot-entry="a"] .omp-sidebar-bot');
		expect(row?.querySelector("time")).toBeNull();
		expect(row?.querySelector('[data-working-arc="turn"]')).not.toBeNull();
		expect(row?.querySelector("[data-bot-line]")).not.toBeNull();
	});

	it("reorders two paired hosts' bots at once by drop, Alt+arrow and the menu, and keeps the order", async () => {
		const mac = bot("m", "Mac bot", { device: "macbook" });
		const mini = bot("n", "Mini bot", { device: "mini" });
		useBotsStore.setState({ state: { bots: [mac, mini], items: [] } });
		useRemoteStore.setState({
			state: {
				...useRemoteStore.getState().state,
				hosts: [
					{ deviceId: "macbook", state: "online" },
					{ deviceId: "mini", state: "online" },
				],
			} as RemoteState,
		});
		await act(async () => {
			useBotsView.getState().setSort("name");
		});
		await render([entry(mac, botFacts(mac, [], 0)), entry(mini, botFacts(mini, [], 0))]);
		const keys = () =>
			[...container.querySelectorAll("[data-bot-order-key]")].map(row => row.getAttribute("data-bot-order-key"));
		const saved = () => JSON.parse(localStorage.getItem("omp.botsView") ?? "{}").order;
		expect(keys()).toEqual(["macbook\0m", "mini\0n"]);
		// The row's press reaches dnd-kit's listener through the hover card, and the row neither selects nor scrolls.
		const press = container.querySelector('[data-bot-order-key="mini\0n"] .omp-sidebar-bot');
		await click(press, "pointerdown");
		expect(dnd.pressed.at(-1)).toBe("mini\0n");
		expect(press?.className).toContain("select-none");
		expect(press?.className).toContain("touch-none");
		// A drop of the mini's bot on the MacBook's switches to Manual and shows the new order at once.
		const open = vi.spyOn(useTabsStore.getState(), "openTab").mockResolvedValue("t");
		try {
			// The click the drop ends with (same task as the pointer's release) does not open the moved bot.
			await act(async () => {
				dnd.props?.onDragStart?.({ active: { id: "mini\0n" } } as never);
				dnd.props?.onDragEnd?.({ active: { id: "mini\0n" }, over: { id: "macbook\0m" } } as never);
				container
					.querySelector('[data-bot-row="n"]')
					?.dispatchEvent(new Event("click", { bubbles: true, cancelable: true }));
			});
			expect(open).not.toHaveBeenCalled();
			expect(useBotsView.getState().sort).toBe("manual");
			expect(keys()).toEqual(["mini\0n", "macbook\0m"]);
			expect(saved()).toEqual(["mini\0n", "macbook\0m"]);
			// The next click does.
			await act(async () => new Promise(resolve => setTimeout(resolve, 0)));
			await click(container.querySelector('[data-bot-row="n"]'));
			expect(open).toHaveBeenCalledOnce();
		} finally {
			open.mockRestore();
		}
		// Alt+↓ on the mini's bot puts it back below.
		await act(async () => {
			container.querySelector('[data-bot-row="n"]')?.dispatchEvent(
				Object.assign(new Event("keydown", { bubbles: true, cancelable: true }), {
					key: "ArrowDown",
					altKey: true,
				}),
			);
		});
		expect(keys()).toEqual(["macbook\0m", "mini\0n"]);
		// Alt+↑ lifts it again.
		await act(async () => {
			container.querySelector('[data-bot-row="n"]')?.dispatchEvent(
				Object.assign(new Event("keydown", { bubbles: true, cancelable: true }), {
					key: "ArrowUp",
					altKey: true,
				}),
			);
		});
		expect(keys()).toEqual(["mini\0n", "macbook\0m"]);
		// The menu's "Move down" moves it below the MacBook's bot.
		await click(container.querySelector('[data-bot-row="n"]'), "contextmenu");
		await click([...document.querySelectorAll('[role="menuitem"]')].find(item => item.textContent === "Move down"));
		expect(keys()).toEqual(["macbook\0m", "mini\0n"]);
		expect(saved()).toEqual(["macbook\0m", "mini\0n"]);
		// A fresh mount (a reload's view) keeps the person's order.
		await act(async () => root.unmount());
		root = createRoot(container as unknown as Element);
		await render([entry(mini, botFacts(mini, [], 0)), entry(mac, botFacts(mac, [], 0))]);
		expect(keys()).toEqual(["macbook\0m", "mini\0n"]);
		// While the mini is not listed, a drop among the others keeps its place for when it returns.
		const here = bot("h", "Here");
		await render([entry(mac, botFacts(mac, [], 0)), entry(here, botFacts(here, [], 0))]);
		await act(async () => {
			dnd.props?.onDragEnd?.({ active: { id: "h" }, over: { id: "macbook\0m" } } as never);
		});
		// The new bot listed below the MacBook's (#257); dropped on it, it takes the top, and the mini keeps its place.
		expect(useBotsView.getState().order).toEqual(["h", "mini\0n", "macbook\0m"]);
	});

	it("says each bot's second line, unfolds its chats and sorts by name on request", async () => {
		const zed = bot("z", "Zed", { specialty: "Reviews pull requests." });
		const ada = bot("a", "Ada", { paused: true });
		useBotsStore.setState({ state: { bots: [zed, ada], items: [] } });
		const zedFacts = botFacts(zed, [], 0);
		await render([
			entry(zed, { ...zedFacts, line: { kind: "purpose", text: "Reviews pull requests." } }, 1),
			entry(ada, botFacts(ada, [], 0)),
		]);
		const names = () =>
			[...container.querySelectorAll("[data-bot-row]")].map(row => row.getAttribute("data-bot-row"));
		// Manual order with no saved order: the oldest first (equal here), then by key.
		expect(container.querySelector('[data-bot-entry="z"] [data-bot-line]')?.textContent).toBe(
			"Reviews pull requests.",
		);
		expect(container.querySelector('[data-bot-entry="a"] [data-bot-line]')?.textContent).toBe("Paused");
		const row = container.querySelector('[data-bot-row="z"]');
		const detail = document.getElementById(row?.getAttribute("aria-describedby") ?? "");
		expect(detail?.querySelector("time")).toBeNull();
		expect(detail?.textContent).toContain("Reviews pull requests.");
		expect(container.querySelector('[data-bot-entry="a"] [data-bot-paused]')).not.toBeNull();
		expect(container.querySelector("[data-test-chat]")).toBeNull();
		await click(container.querySelector('[data-bot-fold="z"]'));
		expect(useBotsView.getState().open).toEqual(["z"]);
		expect(container.querySelector("[data-test-chat]")?.textContent).toBe("chat of Zed");
		await act(async () => useBotsView.getState().setSort("name"));
		expect(names()).toEqual(["a", "z"]);
	});

	it("turns the working arc on a bot whose home chat, worker or item works, here or on a paired host", async () => {
		const idle = bot("i", "Idle");
		const chatting = bot("c", "Chatting", { home: "/s/c-home.jsonl" });
		const delegating = bot("d", "Delegating");
		const remote = bot("r", "Remote", { device: "studio" });
		useBotsStore.setState({ state: { bots: [idle, chatting, delegating, remote], items: [] } });
		await render([
			entry(idle, botFacts(idle, [], 0)),
			entry(
				chatting,
				botFacts(
					chatting,
					[
						{
							path: "/s/c-home.jsonl",
							title: "Home",
							modified: "2026-11-20T00:00:00.000Z",
							waiting: null,
							running: true,
							failed: false,
							unread: false,
						},
					],
					0,
				),
			),
			// No chat row of it runs, but a worker it opened in a project (or an item In progress) does.
			entry(delegating, botFacts(delegating, [], 0, true)),
			// A paired host's bot lists no chat rows here: its host's summaries say it works.
			entry(remote, botFacts(remote, [], 0, true)),
		]);
		const arc = (id: string) => container.querySelector(`[data-bot-entry="${id}"] [data-working-arc="turn"]`);
		expect(arc("i")).toBeNull();
		for (const id of ["c", "d", "r"]) expect(arc(id), id).not.toBeNull();
	});

	it("keeps creation in the header when the list is empty", async () => {
		await render([]);
		expect(container.querySelector("[data-bot-lane]")?.textContent).toBe("");
		expect(container.querySelector('[data-sidebar-bots] [aria-label="New bot"]')).not.toBeNull();
	});

	it("lists a paired host's bot with its host's name, greyed and refusing changes while the host is offline", async () => {
		const ada = bot("a", "Ada");
		const rex = bot("r", "Rex");
		const asking = {
			id: "item-r1",
			bot: "r",
			number: 1,
			session: "/h/rex.jsonl",
			title: "Pick a day",
			status: "needs_you" as const,
			links: [],
			createdAt: "2026-11-01T00:00:00.000Z",
			updatedAt: "2026-11-01T00:00:00.000Z",
			events: [],
			version: 1,
		};
		useBotsStore.setState({
			state: listedBots({
				bots: [ada],
				items: [],
				remote: [{ device: "dev-a", name: "Mini", online: false, bots: [rex], items: [asking] }],
			}),
		});
		useRemoteStore.setState({
			state: { hosts: [{ deviceId: "dev-a", name: "Mini", state: "offline" }] } as unknown as RemoteState,
			downSince: { "dev-a": Date.now() - 60_000 },
		});
		const listed = useBotsStore.getState().state;
		expect(listed.bots.map(known => [known.id, known.device])).toEqual([
			["a", undefined],
			["r", "dev-a"],
		]);
		expect(listed.items[0]?.device).toBe("dev-a");
		await render([entry(ada, botFacts(ada, [], 0)), entry(listed.bots[1] as Bot, botFacts(rex, [], 1))]);
		expect(container.querySelector('[data-bot-entry="a"] [data-bot-owner]')).toBeNull();
		expect(container.querySelector('[data-bot-entry="r"] [data-bot-owner="dev-a"]')?.textContent).toBe(
			"Mini · offline",
		);
		expect(container.querySelector('[data-bot-entry="r"] .opacity-60')).not.toBeNull();
		// Nothing is written here: a change to the host's item is refused before it leaves, naming the host.
		await expect(
			useBotsStore.getState().command({ action: "item", device: "dev-a", id: "item-r1", answer: { choice: 0 } }),
		).rejects.toThrow("Mini is offline");
		expect(command).not.toHaveBeenCalled();
	});
});

describe("bot deletion confirmation", () => {
	const preview = { chats: 1, workers: 2, kept: 3, digest: "a".repeat(64) };

	async function open(lang: "en" | "ko", onDeleted?: () => void) {
		await loadLocale(lang);
		setLanguageOverride(lang);
		openBotDialog({ kind: "delete", bot: bot("a", "Ada"), onDeleted });
		await render([]);
	}

	const dialog = () => document.querySelector('[role="dialog"]');
	const button = (label: string) =>
		[...(dialog()?.querySelectorAll("button") ?? [])].find(b => b.textContent === label);

	it("waits for the preview, hides every zero line and keeps the folder and memory", async () => {
		const pending = Promise.withResolvers<BotDeletePreview>();
		deletePreview.mockReturnValueOnce(pending.promise);
		const ada = bot("a", "Ada");
		useBotsStore.setState({ state: { bots: [ada], items: [] } });
		await render([entry(ada, botFacts(ada, [], 0))]);
		await click(container.querySelector('[data-bot-row="a"]'), "contextmenu");
		await click([...document.querySelectorAll('[role="menuitem"]')].find(item => item.textContent === "Delete bot…"));
		expect(document.querySelector('[role="menu"]')).toBeNull();
		expect(deletePreview).toHaveBeenCalledWith({ id: "a" });
		expect(button("Delete bot")?.hasAttribute("disabled")).toBe(true);
		await act(async () => pending.resolve({ ...preview, chats: 0, workers: 0, kept: 0 }));
		expect(dialog()?.querySelectorAll("[data-bot-delete-count]")).toHaveLength(0);
		expect(dialog()?.textContent).toContain("permanently deletes the bot, its routines and the marked transcripts");
		expect(dialog()?.textContent).not.toContain("Handed-over sessions");
		expect(dialog()?.textContent).toContain("The folder and its memory files will stay at /b/a.");
		await click(button("Cancel"));
		expect(command).not.toHaveBeenCalled();
	});

	it.each([
		{
			lang: "en" as const,
			chats: "Bot chats to delete: 1",
			workers: "Bot-created workers to delete: 2",
			kept: "Sessions to keep: 3",
			handed: "ordinary sessions",
			other: "Other bots keep their chats",
			unknown: "unknown origin",
			permanent: "permanently",
			offline: "Workers on offline devices stay there",
			confirm: "Delete bot",
		},
		{
			lang: "ko" as const,
			chats: "삭제할 봇 채팅: 1개",
			workers: "봇이 만든 워커 2개 삭제",
			kept: "남겨 둘 세션: 3개",
			handed: "일반 세션",
			other: "다른 봇의 채팅은 그 봇에 남고",
			unknown: "누가 만들었는지 알 수 없는",
			permanent: "영구히",
			offline: "오프라인 기기의 워커는 그 기기에 남아요",
			confirm: "봇 삭제",
		},
	])("shows both deleted and kept counts in $lang and submits the exact plan", async row => {
		deletePreview.mockResolvedValueOnce(preview);
		const done = vi.fn();
		await open(row.lang, done);
		for (const kind of ["chats", "workers", "kept"] as const)
			expect(dialog()?.querySelector(`[data-bot-delete-count="${kind}"]`)?.textContent).toBe(row[kind]);
		expect(dialog()?.textContent).toContain("/b/a");
		expect(dialog()?.textContent).toContain(row.permanent);
		expect(dialog()?.textContent).toContain(row.offline);
		for (const note of [row.handed, row.other, row.unknown]) expect(dialog()?.textContent).toContain(note);
		expect(command).not.toHaveBeenCalled();
		await click(button(row.confirm));
		expect(command).toHaveBeenCalledWith({ action: "delete", id: "a", expected: preview });
		expect(done).toHaveBeenCalledOnce();
		expect(dialog()).toBeNull();
	});

	it("reports a failed preview without offering deletion", async () => {
		deletePreview.mockRejectedValueOnce(new Error("Host unavailable"));
		await open("en");
		expect(button("Delete bot")?.disabled).toBe(true);
		expect(dialog()?.textContent).toContain("reopen");
		expect(command).not.toHaveBeenCalled();
		expect(useToastStore.getState().toasts).toMatchObject([
			{ variant: "error", title: "Couldn't preview bot deletion" },
		]);
	});

	it("keeps a failed delete open without offering the old plan again", async () => {
		deletePreview.mockResolvedValueOnce({ ...preview, workers: 0, kept: 0 });
		command.mockRejectedValueOnce(new Error("Connection lost"));
		const done = vi.fn();
		await open("en", done);
		expect(dialog()?.querySelectorAll("[data-bot-delete-count]")).toHaveLength(1);
		await click(button("Delete bot"));
		expect(done).not.toHaveBeenCalled();
		expect(button("Delete bot")?.disabled).toBe(true);
		expect(dialog()?.textContent).toContain("reopen");
		expect(useToastStore.getState().toasts).toMatchObject([{ variant: "error", title: "Couldn't delete the bot" }]);
	});

	it.each([
		{
			lang: "en" as const,
			confirm: "Delete bot",
			changed: "sessions affected by this deletion changed",
			chats: 1,
			workers: 2,
			kept: 3,
		},
		{ lang: "ko" as const, confirm: "봇 삭제", changed: "남겨 둘 세션이 바뀌었어요", chats: 0, workers: 3, kept: 1 },
	])("requires another confirmation for a replacement plan in $lang", async row => {
		const replacement = { chats: row.chats, workers: row.workers, kept: row.kept, digest: "b".repeat(64) };
		const pending = Promise.withResolvers<BotsState>();
		deletePreview.mockResolvedValueOnce(preview);
		command.mockReturnValueOnce(pending.promise);
		const done = vi.fn();
		await open(row.lang, done);
		const original = dialog();
		const confirm = button(row.confirm);
		if (!confirm) throw new Error(`No ${row.confirm} button`);
		await act(async () => {
			confirm.click();
			confirm.click();
		});
		expect(command.mock.calls).toEqual([[{ action: "delete", id: "a", expected: preview }]]);
		expect(dialog()).toBe(original);
		expect(confirm.disabled).toBe(true);
		expect(button(row.lang === "en" ? "Cancel" : "취소")?.disabled).toBe(true);
		await act(async () => pending.resolve({ bots: [bot("a", "Ada")], items: [], deleteChanged: replacement }));
		expect(dialog()).toBe(original);
		expect(dialog()?.textContent).toContain(row.changed);
		for (const kind of ["chats", "workers", "kept"] as const) {
			const line = dialog()?.querySelector(`[data-bot-delete-count="${kind}"]`);
			if (replacement[kind]) expect(line?.textContent).toContain(String(replacement[kind]));
			else expect(line).toBeNull();
		}
		expect(useBotsStore.getState().state).not.toHaveProperty("deleteChanged");
		const cached = snapshots().read("panel", "local", "items.v2")?.value;
		expect(cached).toMatchObject({ kind: "seed" });
		expect(cached).not.toHaveProperty("deleteChanged");
		await act(async () => {
			confirm.dispatchEvent(Object.assign(new Event("click", { bubbles: true }), { detail: 2 }));
		});
		expect(command).toHaveBeenCalledOnce();
		expect(done).not.toHaveBeenCalled();
		await click(button(row.confirm));
		expect(command).toHaveBeenNthCalledWith(2, { action: "delete", id: "a", expected: replacement });
		expect(done).toHaveBeenCalledOnce();
		expect(dialog()).toBeNull();
	});

	it("does not let a late delete reply close a newer confirmation for the same bot", async () => {
		const pending = Promise.withResolvers<BotsState>();
		deletePreview.mockResolvedValueOnce(preview).mockResolvedValueOnce({ ...preview, kept: 4 });
		command.mockReturnValueOnce(pending.promise);
		const done = vi.fn();
		await open("en", done);
		await click(button("Delete bot"));
		await act(async () => openBotDialog({ kind: "delete", bot: bot("a", "Ada") }));
		await act(async () => pending.resolve({ bots: [], items: [] }));
		expect(dialog()?.textContent).toContain("Sessions to keep: 4");
		expect(done).not.toHaveBeenCalled();
		expect(command).toHaveBeenCalledOnce();
	});
});
