/**
 * The sidebar's Bots section: a bot's row opens Home, the options re-sort it, and
 * its menu deletes it through the core after asking.
 */
import type { DndContextProps } from "@dnd-kit/core";
import { parseHTML } from "linkedom";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Bot, BotDeletePreview, BotsState, BotWorker, Room } from "../../../../shared/bots";
import type { RemoteState } from "../../../../shared/ipc-types";
import type { ItemSummary } from "../../../../shared/items-v2";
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
	createdAt: "2026-11-01T00:00:00.000Z",
	...over,
});

const item = (number: number, status: ItemSummary["status"], over: Partial<ItemSummary> = {}): ItemSummary => ({
	id: `item-${number}`,
	bot: "a",
	number,
	status,
	title: "Task",
	session: "/s/home",
	sessionLinks: [],
	version: 1,
	createdAt: "",
	updatedAt: "",
	touched: 0,
	askedAt: null,
	lastEvent: 0,
	othersLast: 0,
	...over,
});

const worker = (session: string, over: Partial<BotWorker> = {}): BotWorker => ({
	session,
	title: "Worker",
	cwd: "/project",
	branch: null,
	since: "",
	state: "working",
	...over,
});

const command = vi.fn(async (_request: unknown): Promise<BotsState> => ({ bots: [], items: [] }));
const deletePreview = vi.fn<(request: { id: string; device: string | null }) => Promise<BotDeletePreview>>();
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

const entry = (value: Bot, facts: BotFacts): SidebarBotEntry => ({
	bot: value,
	facts,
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

const inMenu = (label: string) =>
	[...document.querySelectorAll('[role="menu"] button')].find(item => item.textContent?.includes(label));

describe("bot groups", () => {
	it("a group's menu asks before it deletes the group", async () => {
		await show([crew(["ada", "rex"])]);
		await click(container.querySelector('[data-bot-group-row="crew"]'), "contextmenu");
		await act(() => vi.dynamicImportSettled());
		await click(inMenu("Delete group"));
		expect(document.querySelector('[role="menu"]')).toBeNull();
		expect(command).not.toHaveBeenCalled();
		const dialog = document.querySelector('[role="alertdialog"], [role="dialog"]');
		expect(dialog?.textContent).toContain("Crew");
		await click([...(dialog?.querySelectorAll("button") ?? [])].at(-1));
		expect(command).toHaveBeenCalledWith({ action: "roomDelete", id: "crew" });
	});

	it("draws a group's members in one square of a bot's own size, whatever their number", async () => {
		const names = ["ada", "rex", "mina", "doc", "sora", "haru"];
		const bots = names.map(name => bot(name, name));
		const rooms = names.map((name, at) => ({ ...crew(names.slice(0, at + 1)), id: name, name }));
		useBotsStore.setState({ state: { bots, items: [], rooms } });
		await render(bots.map(value => entry(value, botFacts(value, [], 0))));
		const faces = [...container.querySelectorAll<HTMLElement>("[data-bot-group-faces]")];
		expect(new Set(faces.map(face => face.style.width))).toEqual(new Set(["var(--sc-bot-face, 28px)"]));
		expect(faces.map(face => face.querySelectorAll("[data-bot-avatar]").length)).toEqual([1, 2, 3, 4, 3, 3]);
		expect(faces.map(face => face.querySelector("[data-bot-group-rest]")?.textContent)).toEqual([
			undefined,
			undefined,
			undefined,
			undefined,
			"+2",
			"+3",
		]);
	});

	it("adds its members' work up on its row and never says who answers, as a bot's row", async () => {
		const ada = bot("ada", "Ada", {
			workers: [worker("/s/w1"), worker("/s/setup", { startup: "starting", state: "idle", branch: "setup" })],
		});
		const rex = bot("rex", "Rex", { workers: [worker("/s/review", { state: "idle", branch: "review" })] });
		const asked = { bot: "rex", name: "Rex", state: "asked" as const, at: "" };
		const post = { id: "m1", seq: 1, at: "", author: "owner", name: "", text: "go", turns: [asked], hops: 0 };
		const room = { ...crew(["ada", "rex"]), messages: [post] };
		const row = () => container.querySelector('[data-bot-group="crew"] [data-list-row-secondary]');
		const items = [item(1, "waiting", { bot: "ada" }), item(2, "waiting", { bot: "rex" })];
		useBotsStore.setState({ state: { bots: [ada, rex], items: [...items, item(3, "planned")], rooms: [room] } });
		const entries = [ada, rex].map(value => entry(value, botFacts(value, [], 0)));
		await render(entries);
		expect(
			[...(row()?.querySelectorAll("[data-bot-count]") ?? [])].map(count => [
				count.getAttribute("data-bot-count"),
				count.textContent,
			]),
		).toEqual([
			["working", "2"],
			["review", "1"],
			["waiting", "2"],
		]);
		// The counts alone, in a bot row's own box: nothing beside them takes their line.
		expect(row()?.textContent).toBe("212");
		expect(row()?.querySelector("[data-bot-count]")?.parentElement?.getAttribute("aria-label")).toBe(
			"In progress 2 · In review 1 · Waiting 2",
		);
		await act(async () => useBotsStore.setState({ state: { bots: [bot("rex", "Rex")], items: [], rooms: [room] } }));
		expect(row()?.textContent).toBe("You: go");
	});

	it("keeps the person's order of the groups, a paired computer's too, over a restart", async () => {
		const names = ["one", "two", "three"];
		const rooms: Room[] = names.map(id => ({ ...crew(["ada"]), id, name: id }));
		// The same id on another computer is another group.
		rooms.push({ ...rooms[0], device: "mini", name: "far" });
		const order = () =>
			[...container.querySelectorAll("[data-bot-group-row]")].map(
				row => row.querySelector("[data-bot-group-unread], .truncate")?.textContent,
			);
		const press = (id: string, key: string) =>
			act(async () => {
				const row = container.querySelector(`[data-bot-group-row="${id}"]`);
				row?.dispatchEvent(
					Object.assign(new Event("keydown", { bubbles: true, cancelable: true }), { key, altKey: true }),
				);
			});
		await show(rooms);
		expect(order()).toEqual(["one", "two", "three", "far"]);
		await click(container.querySelector('[data-room-device="mini"] [data-bot-group-row]'), "contextmenu");
		await act(() => vi.dynamicImportSettled());
		await click(inMenu("Move up"));
		await press("one", "ArrowDown");
		expect(order()).toEqual(["two", "one", "far", "three"]);
		const saved = JSON.parse(localStorage.getItem("omp.botsView") ?? "{}").groupOrder;
		expect(saved).toEqual(["two", "one", "mini\0one", "three"]);
		// One not listed now keeps its place, and a new one lands below.
		await show([rooms[2], rooms[0], { ...rooms[0], id: "new", name: "new" }]);
		await press("three", "ArrowUp");
		expect(order()).toEqual(["three", "one", "new"]);
		await show([...rooms, { ...rooms[0], id: "new", name: "new" }]);
		expect(order()).toEqual(["two", "three", "far", "one", "new"]);
	});

	const ada = bot("ada", "Ada", { home: "/s/ada.jsonl" });
	const rex = bot("rex", "Rex");
	const solo = bot("solo", "Solo");
	const crew = (members: string[]): Room => ({
		id: "crew",
		name: "Crew",
		members,
		replyMode: `bot:${members[0]}`,
		createdAt: "2026-12-01T00:00:00Z",
		messages: [],
		lastSeq: 0,
		seen: {},
		threads: {},
	});
	const show = async (rooms: Room[]) => {
		useBotsStore.setState({ state: { bots: [ada, rex, solo], items: [], rooms } });
		await render([ada, rex, solo].map(value => entry(value, botFacts(value, [], 0))));
	};
	const under = (section: string) =>
		[...container.querySelectorAll(`${section} [data-bot-row]`)].map(row => row.getAttribute("data-bot-row"));

	it("turns one group arc for a local or paired member, even without an item, and keeps the preview", async () => {
		const far = bot("rex", "Far", { device: "mini" });
		const bots = [ada, rex, far];
		const rooms = [{ ...crew(["ada", "rex"]), roster: [ada, far] }];
		useBotsStore.setState({ state: { bots, rooms, items: [] } });
		const draw = (busy: Bot) => render(bots.map(value => entry(value, botFacts(value, [], 0, value === busy))));
		const row = () => container.querySelector('[data-bot-group="crew"]');
		const line = () => row()?.querySelector("[data-list-row-secondary]");
		const arcs = () => line()?.querySelectorAll('[data-working-arc="turn"]');
		await draw(rex); // The same id on another computer is not a member.
		expect(arcs()).toHaveLength(0);
		const preview = line()?.textContent;
		for (const member of [ada, far]) {
			await draw(member);
			expect(arcs()).toHaveLength(1);
			expect(row()?.querySelector("[data-bot-group-row]")?.textContent).toContain("Working");
			expect(line()?.textContent).toBe(preview);
			expect(row()?.querySelector('[data-face-mood="thinking"]')?.getAttribute("data-bot-face")).toBe(member.id);
		}
		for (const status of ["planned", "working"] as const) {
			const items = [item(1, status, { bot: "ada" })];
			await act(async () => useBotsStore.setState({ state: { bots, rooms, items } }));
			expect(line()?.querySelector(`[data-bot-count="${status}"]`)?.textContent).toBe("1");
			expect(arcs()).toHaveLength(1);
		}
		await draw(rex);
		expect(arcs()).toHaveLength(0);
		expect(line()?.querySelector('[data-bot-count="working"]')?.textContent).toBe("1");
	});

	it("keeps just member rows across groups and search even with old expanded chats saved", async () => {
		useBotsView.setState({ open: ["ada", "crew", "ops", "crew/ada", "ops/ada"] });
		await show([crew(["ada", "rex"]), { ...crew(["ada"]), id: "ops", name: "Ops" }]);
		expect(under("[data-bot-groups]")).toEqual(["ada", "rex", "ada"]);
		expect(container.querySelector("[data-bot-chats], [data-bot-fold]")).toBeNull();
		await act(async () => {
			root.render(
				<I18nProvider>
					<SidebarBots entries={[entry(ada, botFacts(ada, [], 0))]} filtering query="Ada" />
				</I18nProvider>,
			);
		});
		expect(under("[data-sidebar-bots]")).toEqual(["ada"]);
		expect(container.querySelector("[data-bot-chats], [data-bot-fold]")).toBeNull();
	});

	it("stand above Bots, which leaves their members out until they are in no group", async () => {
		await show([]);
		expect(container.querySelector("[data-bot-groups]")).toBeNull();
		expect(under("[data-sidebar-bots]")).toEqual(["ada", "rex", "solo"]);
		await show([crew(["ada", "rex"])]);
		const sections = [...container.querySelectorAll("section")];
		expect(sections.map(section => section.hasAttribute("data-bot-groups"))).toEqual([true, false]);
		expect(sections[0]?.textContent).toContain("Bot groups");
		expect(under("[data-sidebar-bots]")).toEqual(["solo"]);
		// Taken out of the group, then the group deleted: back in the list, in the same order.
		await show([crew(["ada"])]);
		expect(under("[data-sidebar-bots]")).toEqual(["rex", "solo"]);
		await show([]);
		expect(under("[data-sidebar-bots]")).toEqual(["ada", "rex", "solo"]);
	});

	it("unfold to member rows that open Home directly", async () => {
		await show([crew(["ada", "rex"])]);
		await click(container.querySelector('[data-bot-group-fold="crew"]'));
		expect(container.querySelector('[data-bot-group-fold="crew"]')?.getAttribute("aria-expanded")).toBe("true");
		expect(under('[data-bot-group-members="crew"]')).toEqual(["ada", "rex"]);
		const open = vi.spyOn(useTabsStore.getState(), "openTab").mockResolvedValue("tab");
		try {
			await click(container.querySelector('[data-bot-group-members="crew"] [data-bot-row="ada"]'));
			expect(open).toHaveBeenCalledTimes(1);
			expect(open.mock.calls[0]?.[0]).toMatchObject({ botHome: { id: "ada", rotate: false } });
		} finally {
			open.mockRestore();
		}
	});

	it("of a paired computer stand beside one here of the same id, each with its own members and fold", async () => {
		const far = bot("far", "Far", { device: "mini" });
		const theirs: Room = {
			...crew(["far", "rex"]),
			device: "mini",
			roster: [
				{ id: "far", name: "Far", device: "mini" },
				{ id: "rex", name: "Rex" },
			],
			lastSeq: 3,
			ownerSeen: 1,
		};
		const state = (online: boolean) => ({
			bots: [ada, rex, solo, far],
			items: [],
			rooms: [crew(["ada"]), theirs],
			remote: [{ device: "mini", name: "Mini", online, bots: [far], items: [] }],
		});
		const draw = async (online: boolean) => {
			useBotsStore.setState({ state: state(online) as never });
			await render([ada, rex, solo, far].map(value => entry(value, botFacts(value, [], 0))));
		};
		await draw(true);
		// A bot of this computer in a group there is no longer under Bots here.
		expect(under("[data-sidebar-bots]")).toEqual(["solo"]);
		const group = (device?: string) =>
			[...container.querySelectorAll('[data-bot-group="crew"]')].find(
				row => row.getAttribute("data-room-device") === (device ?? null),
			);
		await click(group("mini")?.querySelector("[data-bot-group-fold]"));
		expect(group("mini")?.querySelector("[data-bot-group-fold]")?.getAttribute("aria-expanded")).toBe("true");
		expect(group()?.querySelector("[data-bot-group-fold]")?.getAttribute("aria-expanded")).toBe("false");
		expect(group("mini")?.querySelector("[data-bot-owner]")?.textContent).toBe("Mini");
		expect(group("mini")?.querySelector("[data-bot-group-unread]")?.getAttribute("data-bot-group-unread")).toBe("2");
		expect(group()?.querySelector("[data-bot-group-unread]")).toBeNull();
		await click(container.querySelector('[data-sidebar-bots] [data-bot-row="solo"]'), "contextmenu");
		await click(inMenu("Add to Crew (Mini)"));
		expect(command.mock.calls.map(([request]) => request)).toEqual([
			{ action: "roomUpdate", id: "crew", device: "mini", bots: ["far", "rex", "solo"] },
		]);
		// Away, it is still there to read and takes no change.
		await draw(false);
		await click(group("mini")?.querySelector("[data-bot-group-row]"), "contextmenu");
		expect(inMenu("Open group")?.hasAttribute("disabled")).toBe(false);
		for (const label of ["Edit group", "Delete group"]) {
			const choice = inMenu(label);
			expect(choice?.hasAttribute("disabled") || choice?.getAttribute("aria-disabled") === "true").toBe(true);
		}
	});

	it("tell in a member's description and tooltip what its half line has no room for", async () => {
		const far = bot("far", "Far", { device: "mini" });
		useBotsStore.setState({
			state: {
				bots: [ada, rex, far],
				items: [item(1, "working", { bot: "ada" }), item(2, "planned", { bot: "ada" })],
				rooms: [crew(["ada", "rex", "far"])],
				remote: [{ device: "mini", name: "Mini", online: true, bots: [far], items: [] }],
			} as never,
		});
		useBotsView.setState({ open: ["crew"] });
		const waits = { path: "/s/ada", title: "Ship it", running: false, waiting: "Approval", failed: false };
		const chat = { ...waits, unread: false, modified: "2026-12-01T00:00:00.000Z" };
		await render([
			entry(ada, botFacts(ada, [chat], 0)),
			entry(rex, botFacts(rex, [], 0)),
			entry(far, botFacts(far, [], 0)),
		]);
		const row = (id: string) => container.querySelector(`[data-bot-group-members] [data-bot-row="${id}"]`);
		const line = (id: string) => row(id)?.closest(".omp-list-row");
		const said = "Approval · Ship it · In progress 1 · Planned 1";
		expect(row("ada")?.getAttribute("title")).toBe(`Ada · ${said}`);
		expect(document.getElementById(row("ada")?.getAttribute("aria-describedby") ?? "")?.textContent).toBe(said);
		expect(line("ada")?.querySelector("[data-list-row-secondary]")).toBeNull();
		expect(line("ada")?.querySelectorAll("[data-bot-count]")).toHaveLength(2);
		// Nothing at hand leaves no empty place, and only another computer than the group's is named.
		expect(line("rex")?.querySelector("[data-list-row-end]")).toBeNull();
		expect(row("rex")?.getAttribute("title")).toBe("Rex");
		expect(line("far")?.querySelector("[data-bot-owner]")?.textContent).toBe("Mini");
		expect(row("far")?.getAttribute("title")).toBe("Far · Mini");
	});

	it("take a bot in and let it go from its menu", async () => {
		const before = [crew(["ada", "rex"])];
		await show(before);
		await click(container.querySelector('[data-bot-group-fold="crew"]'));
		await click(container.querySelector('[data-bot-groups] [data-bot-row="rex"]'), "contextmenu");
		await click(inMenu("Remove from Crew"));
		await show(before);
		await click(container.querySelector('[data-sidebar-bots] [data-bot-row="solo"]'), "contextmenu");
		await click(inMenu("Add to Crew"));
		expect(command.mock.calls.map(([request]) => request)).toEqual([
			{ action: "roomUpdate", id: "crew", bots: ["ada"] },
			{ action: "roomUpdate", id: "crew", bots: ["ada", "rex", "solo"] },
		]);
	});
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
			expect(open).toHaveBeenCalledTimes(1);
			expect(row?.hasAttribute("aria-expanded")).toBe(false);
			expect(container.querySelector("[data-bot-fold], [data-bot-chats]")).toBeNull();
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

	it.each([undefined, "studio"])("offers no chat list or creation action in the bot menu on %s", async device => {
		const ada = bot("ada", "Ada", { device, home: "/s/home", sessions: ["/s/home", "/s/old"] });
		useBotsStore.setState({ state: { bots: [ada], items: [] } });
		await render([entry(ada, botFacts(ada, [], 0))]);
		await click(container.querySelector("[data-bot-row]"), "contextmenu");
		for (const action of ["New bot", "Open items", "Bot settings", "Delete bot"]) expect(inMenu(action)).toBeTruthy();
		expect(document.querySelector('[role="menu"]')?.textContent).not.toMatch(/chat/i);
	});

	it("edits only the selected host's row when another computer has the same bot id", async () => {
		const here = bot("same", "Here");
		const there = bot("same", "There", { device: "studio" });
		useBotsStore.setState({ state: { bots: [here, there], items: [] } });
		await render([entry(here, botFacts(here, [], 0)), entry(there, botFacts(there, [], 0))]);
		await click(container.querySelector('[data-bot-order-key="studio\0same"] [data-bot-row]'), "contextmenu");
		await click(inMenu("Rename"));
		const inputs = container.querySelectorAll("input");
		expect(inputs).toHaveLength(1);
		const input = inputs[0]!;
		expect(input.value).toBe("There");
		const props = () =>
			Reflect.get(input, Object.keys(input).find(key => key.startsWith("__reactProps$"))!) as {
				onChange: (event: { target: { value: string } }) => void;
				onBlur: () => void;
			};
		await act(async () => props().onChange({ target: { value: "Updated" } }));
		await act(async () => props().onBlur());
		expect(command).toHaveBeenCalledExactlyOnceWith({
			action: "update",
			id: "same",
			device: "studio",
			name: "Updated",
		});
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

	it("keeps the arc for work outside the item list without showing a purpose, an age or a made-up count", async () => {
		const ada = bot("a", "Ada", { specialty: "Reviews pull requests." });
		useBotsStore.setState({ state: { bots: [ada], items: [] } });
		const facts = botFacts(ada, [], 0, true);
		await render([entry(ada, { ...facts, latest: "2026-11-01T00:00:00.000Z" })]);
		const row = container.querySelector('[data-bot-entry="a"] .omp-sidebar-bot');
		expect(row?.querySelector("time")).toBeNull();
		expect(row?.querySelector('[data-working-arc="turn"]')).not.toBeNull();
		expect(row?.textContent).not.toContain(ada.specialty);
		expect(row?.querySelector("[data-item-glyph]")).toBeNull();
	});

	it("counts each open item once, including review, and only adds workers without an item", async () => {
		await loadLocale("ko");
		setLanguageOverride("ko");
		const ada = bot("a", "Ada", {
			workers: [
				worker("review", { state: "idle", branch: "feature", itemId: "item-2" }),
				worker("linked", { tabId: "worker-tab" }),
				worker("waiting"),
				worker("closed-item", { itemId: "item-9" }),
				worker("archived", { itemId: "past", state: "idle", branch: "old" }),
				worker("standalone"),
				worker("setup", { state: "working", startup: "starting", branch: "setup" }),
				worker("queue", { state: "working", startup: "queued", branch: "queued" }),
				worker("branch", { state: "idle", branch: "check" }),
				worker("idle", { state: "idle" }),
				worker("closed", { state: "closed", branch: "old" }),
			],
		});
		const items = [
			item(1, "planned"),
			item(2, "working", { reviewPassed: true }),
			item(3, "working", { stage: "review", workerDone: true }),
			item(4, "working", { workerDone: true, sessionLinks: ["worker-tab"] }),
			item(5, "working", { workerDone: true, live: true }),
			item(6, "waiting", { sessionLinks: ["waiting"] }),
			item(7, "needs_you"),
			item(8, "needs_you"),
			item(9, "done"),
			item(10, "canceled", { sessionLinks: ["closed-item"] }),
			item(11, "working"),
			item(12, "planned", { bot: "b" }),
		];
		useBotsStore.setState({ state: { bots: [ada], items } });
		await render([entry(ada, botFacts(ada, [], 2, true))]);
		const button = container.querySelector('[data-bot-row="a"]')!;
		const detail = document.getElementById(button.getAttribute("aria-describedby")!);
		const label = "진행중 5 · 검토중 2 · 병합대기 1 · 대기 4 · 예정 1";
		expect(button.getAttribute("title")).toBe(label);
		expect(detail?.querySelector("[aria-label]")?.getAttribute("aria-label")).toBe(label);
		expect(
			[...detail!.querySelectorAll("[data-item-glyph]")].map(mark => [
				mark.getAttribute("data-item-glyph"),
				mark.parentElement?.textContent,
			]),
		).toEqual([
			["working", "5"],
			["review", "2"],
			["merge", "1"],
			["waiting", "4"],
			["planned", "1"],
		]);
		expect(detail?.querySelectorAll("[data-working-arc]")).toHaveLength(1);
	});

	it("keeps same-id hosts separate and updates only when review is requested", async () => {
		const here = bot("a", "Ada");
		const there = bot("a", "Rex", { device: "studio" });
		const bots = [here, there];
		const peer = { ...item(1, "waiting"), device: "studio" };
		const state = { bots, items: [item(1, "working"), peer] };
		useBotsStore.setState({ state });
		await render(bots.map(bot => entry(bot, botFacts(bot, [], 0))));
		const labels = () => [...container.querySelectorAll("[data-bot-row]")].map(row => row.getAttribute("title"));
		expect(labels()).toEqual(["In progress 1", "Waiting 1"]);
		// The feed patches a slot without changing the array or either bot's identity.
		await act(async () => {
			state.items[0] = item(1, "working", { workerDone: true });
			useBotsStore.setState({ state });
		});
		expect(labels()).toEqual(["In progress 1", "Waiting 1"]);
		await act(async () => {
			state.items[0] = item(1, "working", { workerDone: true, stage: "review" });
			useBotsStore.setState({ state });
		});
		expect(labels()).toEqual(["In review 1", "Waiting 1"]);
		expect(container.querySelectorAll("[data-item-glyph]")).toHaveLength(2);
	});

	it.each([
		[null, undefined, "In progress 1"],
		["feature", undefined, "In progress 1"],
		["feature", true, "Ready to merge 1"],
	] as const)("only announces a merge for an approved branch (%s, %s)", async (branch, reviewPassed, expected) => {
		const ada = bot("a", "Ada", { workers: [worker("w", { state: "idle", branch, itemId: "item-1" })] });
		useBotsStore.setState({
			state: { bots: [ada], items: [item(1, "working", { workerDone: true, reviewPassed })] },
		});
		await render([entry(ada, botFacts(ada, [], 0))]);
		expect(container.querySelector('[data-bot-row="a"]')?.getAttribute("title")).toBe(expected);
		const glyph = reviewPassed ? "merge" : "working";
		expect(container.querySelector(`[data-item-glyph="${glyph}"]`)?.parentElement?.textContent).toBe("1");
	});

	it.each([
		["paused", "Paused"],
		["failed", "Couldn't finish · Build"],
	] as const)("describes the %s state together with the work counts", async (kind, expected) => {
		const ada = bot("a", "Ada", { paused: kind === "paused" });
		const facts = botFacts(ada, [], 0);
		facts.line = kind === "paused" ? { kind } : { kind, chat: "Build" };
		useBotsStore.setState({ state: { bots: [ada], items: [item(1, "planned")] } });
		await render([entry(ada, facts)]);
		const button = container.querySelector('[data-bot-row="a"]')!;
		// aria-describedby wins over aria-description, so both parts must be in the referenced content.
		const descriptions = button
			.getAttribute("aria-describedby")!
			.split(" ")
			.map(id => {
				const node = document.getElementById(id)!;
				return node.querySelector('[role="img"]')?.getAttribute("aria-label") ?? node.textContent;
			});
		expect(descriptions).toEqual([expected, "Planned 1"]);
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

	it("shows only the name for idle bots and sorts by name without chat controls", async () => {
		const zed = bot("z", "Zed", { specialty: "SOUL.md first line" });
		const ada = bot("a", "Ada", { paused: true });
		useBotsStore.setState({ state: { bots: [zed, ada], items: [item(1, "done"), item(2, "canceled")] } });
		await render([entry(zed, botFacts(zed, [], 0)), entry(ada, botFacts(ada, [], 0))]);
		const names = () =>
			[...container.querySelectorAll("[data-bot-row]")].map(row => row.getAttribute("data-bot-row"));
		// Manual order with no saved order: the oldest first (equal here), then by key.
		expect(container.querySelector('[data-bot-entry="z"]')?.textContent).toBe("Zed");
		expect(container.querySelector('[data-bot-row="a"]')?.textContent).toBe("Ada");
		expect(container.querySelector('[data-bot-entry="a"] [hidden]')?.textContent).toBe("Paused");
		expect(container.querySelector("[data-list-row-secondary]")).toBeNull();
		expect(container.querySelector('[data-bot-row="z"]')?.hasAttribute("aria-describedby")).toBe(false);
		expect(container.querySelector('[data-bot-entry="a"] [data-bot-paused]')).not.toBeNull();
		expect(container.querySelector("[data-bots-collapse-all], [data-bot-fold], [data-bot-chats]")).toBeNull();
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

	it("waits for the preview, hides every zero line and keeps a custom folder and memory", async () => {
		const pending = Promise.withResolvers<BotDeletePreview>();
		deletePreview.mockReturnValueOnce(pending.promise);
		const ada = bot("a", "Ada");
		useBotsStore.setState({ state: { bots: [ada], items: [] } });
		await render([entry(ada, botFacts(ada, [], 0))]);
		await click(container.querySelector('[data-bot-row="a"]'), "contextmenu");
		await click([...document.querySelectorAll('[role="menuitem"]')].find(item => item.textContent === "Delete bot…"));
		expect(document.querySelector('[role="menu"]')).toBeNull();
		expect(deletePreview).toHaveBeenCalledWith({ id: "a", device: null });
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
		{ lang: "en" as const, warning: "including memory, skills and attachments" },
		{ lang: "ko" as const, warning: "기억, 스킬, 첨부 파일" },
	])("warns about the exact managed folder on the host in $lang", async row => {
		deletePreview.mockResolvedValueOnce({ ...preview, deleteFolder: "/bots/모모" });
		await open(row.lang, vi.fn());
		expect(dialog()?.textContent).toContain(row.warning);
		expect(dialog()?.textContent).toContain("/bots/모모");
		expect(dialog()?.textContent).not.toContain("/b/a");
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
		expect(command).toHaveBeenCalledWith({ action: "delete", id: "a", device: null, expected: preview });
		expect(done).toHaveBeenCalledOnce();
		expect(dialog()).toBeNull();
	});

	it("keeps confirmation and submission on the selected host even if the local id matches", async () => {
		const here = bot("a", "Ada");
		const there = bot("a", "Remote", { device: "studio" });
		useBotsStore.setState({ state: { bots: [here, there], items: [] } });
		deletePreview.mockResolvedValueOnce(preview);
		openBotDialog({ kind: "delete", bot: there });
		await render([]);
		expect(deletePreview).toHaveBeenCalledWith({ id: "a", device: "studio" });
		await click(button("Delete bot"));
		expect(command).toHaveBeenCalledExactlyOnceWith({
			action: "delete",
			id: "a",
			device: "studio",
			expected: preview,
		});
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
		{
			lang: "ko" as const,
			confirm: "봇 삭제",
			changed: "삭제 대상 폴더나 세션이 바뀌었어요",
			chats: 0,
			workers: 3,
			kept: 1,
		},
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
		expect(command.mock.calls).toEqual([[{ action: "delete", id: "a", device: null, expected: preview }]]);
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
		expect(command).toHaveBeenNthCalledWith(2, { action: "delete", id: "a", device: null, expected: replacement });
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
