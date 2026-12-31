/**
 * A bot group on screen: who answers and what it writes as it writes it, Stop for all and for one, the `@` list's keys,
 * a member's card answered in the room, making and changing a group, and nothing left listening once the room closes.
 */
import { parseHTML } from "linkedom";
import { act, Profiler, type ReactNode } from "react";
import type { Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { a2uiMarkerForm } from "../../../../../resources/gui-bridge/modes/a2ui-contracts";
import type { Bot, BotsRequest, BotsState, Item, Room, RoomLive, RoomMessage, RoomTurn } from "../../../../shared/bots";
import type { ExtensionUIResponse } from "../../../../shared/rpc-types";
import type { SessionSummary } from "../../../../shared/session-summary";
import type { ExtensionUiStore } from "../../../stores/extension-ui";

const { document, window, Event, CustomEvent, HTMLElement, HTMLTextAreaElement, Node, MouseEvent } =
	parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
Object.assign(globals, { document, window, Event, CustomEvent, HTMLElement, Element: window.Element, Node });
globals.MouseEvent = MouseEvent ?? Event;
globals.IS_REACT_ACT_ENVIRONMENT = true;
globals.requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);
globals.cancelAnimationFrame = clearTimeout;
const nextFrame = () =>
	act(async () => {
		await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
	});
globals.CSS ??= { escape: (value: string) => value };
const elementPrototype = HTMLElement.prototype as unknown as Record<string, unknown>;
if (typeof elementPrototype.focus !== "function") elementPrototype.focus = () => {};
Object.assign(HTMLTextAreaElement.prototype, { setSelectionRange() {} });
Object.defineProperty(document, "oninput", { value: null, writable: true, configurable: true });

const { createRoot } = await import("react-dom/client");
const { I18nProvider, loadLocale, setLanguageOverride, translate } = await import("../../../lib/i18n");
const { preloadMarkdownPipeline } = await import("../../../lib/markdown");
const { resetBotsForTest, useBotsStore } = await import("../../../stores/bots");
const { useBotQuestionsUi } = await import("../../../stores/bot-questions");
const { useTabsStore } = await import("../../../stores/tabs");
const { useAccountsStore } = await import("../../../stores/accounts");
const { useToastStore } = await import("../../../stores/toast");
const { useHostedSessionsStore } = await import("../../../stores/hosted-sessions");
const { useRemoteStore } = await import("../../../stores/remote");
const { ensureTabRuntime } = await import("../../../stores/tab-runtime");
const { sessionRuntimeStore } = await import("../../../stores/session-runtime-context");
const { SidebarBotGroups } = await import("../../layout/sidebar/SidebarBotGroups");
const { PageTabArea } = await import("../../layout/PageTabArea");
const { BotDialogs } = await import("../BotDialogs");
const { useBotDialogs } = await import("../bot-launch");
const { openPageTab, pageTabId, usePageTabs } = await import("../../../stores/page-tabs");
const { useUiStore } = await import("../../../stores/ui");
const { useItemsUi } = await import("../items/item-store");
const { BotRoom } = await import("./BotRoom");
const { RoomPanel } = await import("./RoomPanel");
const { openRoomTurns, roomAnswering, roomPreview, roomWorking } = await import("./room-faces");
await import("../../../lib/a2ui/A2uiSurfaceBody");
const { flush } = await import("../../../test-support/clock");
const { applyRoomLive, useLiveRoom, useRoomLive } = await import("./room-live");
await Promise.all([
	import("../../dialogs/ExtensionDialogContent"),
	import("../../dialogs/prompt/PromptSurface"),
	import("../../dialogs/prompt/QuestionCard"),
	import("../BotQuestionCard"),
]);
await import("./GroupDialog");
await preloadMarkdownPipeline();

const bot = (id: string, name: string): Bot => ({
	id,
	name,
	folder: `/b/${id}`,
	home: `/s/${id}-home.jsonl`,
	sessions: [],
	paused: false,
	model: null,
	autoApprove: false,
	reach: [],
	staleDays: null,
	createdAt: "2026-12-01T00:00:00Z",
});
const BOTS = [bot("ada", "Ada"), bot("rex", "Rex"), bot("mina", "Mina")];
const AT = "2026-12-01T00:00:00Z";
const summary = (sessionPath: string, ask?: SessionSummary["ask"]): SessionSummary => ({
	sessionPath,
	tabId: sessionPath,
	cwd: "/w",
	kind: "agent",
	status: "running",
	agents: [],
	ask,
});
const turn = (id: string, state: RoomTurn["state"], over: Partial<RoomTurn> = {}): RoomTurn => ({
	bot: id,
	name: BOTS.find(entry => entry.id === id)?.name ?? id,
	state,
	at: AT,
	...over,
});
const post = (seq: number, author: string, text: string, turns: RoomTurn[] = []): RoomMessage => ({
	id: `m${seq}`,
	seq,
	at: AT,
	author,
	name: "",
	text,
	turns,
	hops: 0,
});
const room = (over: Partial<Room> = {}): Room => ({
	id: "r1",
	name: "Crew",
	members: ["ada", "rex", "mina"],
	replyMode: "bot:ada",
	createdAt: AT,
	messages: [],
	lastSeq: 0,
	seen: {},
	threads: { ada: "/s/ada-room.jsonl", rex: "/s/rex-room.jsonl" },
	...over,
});

let answer: BotsState;
/** The tabs files were read by. */
const statted: string[] = [];
const command = vi.fn(async (_request: BotsRequest): Promise<BotsState> => answer);
const itemChange = vi.fn(async () => ({}));
const watchRoom = vi.fn(async (_id: string | null, _device?: string) => {});
const listeners = new Set<(change: RoomLive) => void>();
const respondExtensionUi = vi.fn((_response: ExtensionUIResponse, _tabId?: string) => {});
Reflect.set(window, "omp", {
	bots: {
		command,
		itemChange,
		watchRoom,
		onRoomLive: (listener: (change: RoomLive) => void) => {
			listeners.add(listener);
			return () => listeners.delete(listener);
		},
		itemsV2: async () => ({
			protocol: 2,
			kind: "seed",
			version: "desk.1",
			open: [],
			counts: {},
			bots: answer.bots,
			rooms: answer.rooms,
		}),
		onItemsV2Changed: () => () => {},
		// An opened item reads its files once its page has loaded.
		artifacts: async () => ({ artifacts: [], holder: null }),
	},
	ui: { respondExtensionUi, submitWorkQuestion: respondExtensionUi },
	system: { openExternal: async () => {} },
	fs: {
		pathForFile: () => "",
		// Let go once the page has gone, after a test's own files have.
		releaseMediaStream: () => {},
		uploadToHost: async (tabId: string, file: File) => ({ ok: tabId.startsWith("~rooms"), path: `/up/${file.name}` }),
		stat: async (path: string, tabId?: string) =>
			tabId && statted.push(tabId) && tabId.startsWith("~rooms")
				? { ok: true, size: path.length, mtimeMs: 1 }
				: { ok: false, code: "file_not_found" },
	},
});

let container: HTMLElement;
let root: Root;
const draw = (node: ReactNode) => act(async () => root.render(<I18nProvider>{node}</I18nProvider>));
const live = (change: RoomLive) =>
	act(async () => {
		for (const listener of listeners) listener(change);
	});
const $ = (selector: string) => document.querySelector(selector) as unknown as HTMLElement | null;
const $$ = (selector: string) => [...document.querySelectorAll(selector)] as unknown as HTMLElement[];
const button = (label: string) =>
	$$("button").find(entry => entry.getAttribute("aria-label") === label || entry.textContent?.trim() === label);
async function click(target: HTMLElement | null | undefined) {
	if (!target) throw new Error("nothing to click");
	await act(async () => {
		target.dispatchEvent(new Event("click", { bubbles: true, cancelable: true }) as never);
	});
}
/** What React holds for `target`: linkedom has no caret, so typing goes through the handlers themselves. */
function handlers(target: HTMLElement | null): Record<string, (event: object) => void> {
	const key = Object.keys(target ?? {}).find(name => name.startsWith("__reactProps$"));
	if (!key) throw new Error("not a React element");
	return Reflect.get(target as object, key);
}
const box = () => $("[data-bot-room-box] textarea");
const type = (value: string) =>
	act(async () => handlers(box()).onChange({ target: { value, selectionStart: value.length } }));
async function key(name: string, over: object = {}) {
	const event = { key: name, shiftKey: false, nativeEvent: {}, preventDefault: vi.fn(), stopPropagation: vi.fn() };
	await act(async () => handlers(box()).onKeyDown({ ...event, ...over }));
	return event;
}
const options = () => $$('[data-bot-room-mentions] [role="option"]');
const optionNames = () => options().map(option => option.querySelector("[data-room-mention-name]")?.textContent);

beforeEach(() => {
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container);
	answer = { bots: BOTS, items: [], rooms: [room()] };
	useBotsStore.setState({ state: answer });
});

afterEach(async () => {
	await act(async () => root.unmount());
	setLanguageOverride(null);
	for (const node of [...document.body.childNodes]) node.remove();
	resetBotsForTest();
	useBotDialogs.getState().close();
	usePageTabs.setState({ tabs: [], order: [] });
	useItemsUi.setState({ open: {}, only: {}, pending: {} });
	useBotQuestionsUi.setState({ openByTab: {}, focusByTab: {} });
	useUiStore.getState().closeDestination();
	useTabsStore.setState({ tabs: [], activeTabId: null });
	useHostedSessionsStore.setState({ summaries: {} });
	useRemoteStore.setState({ state: null });
	for (const spy of [command, itemChange, watchRoom, respondExtensionUi]) spy.mockClear();
});

describe("a room's reading position", () => {
	const messages = [post(1, "owner", "Start"), post(2, "ada", "Answer")];
	const scroller = () => {
		const box = $("[data-bot-room-messages]");
		if (!box) throw new Error("Missing room scroller");
		return box;
	};
	const leave = () => act(async () => useUiStore.getState().closeDestination());
	const show = (key = "r1") => act(async () => openPageTab("room", key));
	const jumpHidden = () => $("[data-bot-room] [data-jump-to-latest]")?.hasAttribute("aria-hidden");
	const sendInput = (type: string, fields: object, target = scroller()) =>
		target.dispatchEvent(Object.assign(new Event(type, { bubbles: true }), fields) as never);
	const tops = new WeakMap<HTMLElement, number>();
	const reportScroll = (top: number) =>
		act(async () => {
			const box = scroller();
			// A touch can overshoot the end even though the browser clamps script writes.
			tops.set(box, top);
			handlers(box).onScroll({ currentTarget: box });
		});
	// A scroll event by itself can also be a browser clamp. Model the reader's input separately.
	const scroll = (top: number) => {
		sendInput("wheel", { deltaY: top - scroller().scrollTop });
		return reportScroll(top);
	};
	const observers = new Map<() => void, Set<Element>>();
	const resize = (target: Element | null) =>
		act(async () => {
			if (!target) throw new Error("Missing resize target");
			for (const [notify, targets] of [...observers]) if (targets.has(target)) notify();
		});
	let height: number;
	let content: number;
	let writes: number;
	beforeEach(async () => {
		// Linkedom has no layout. A new scroller starts at zero and the browser clamps every write.
		height = 300;
		content = 1000;
		writes = 0;
		Object.defineProperties(elementPrototype, {
			clientHeight: { configurable: true, get: () => height },
			offsetHeight: {
				configurable: true,
				get(this: HTMLElement) {
					return this.hasAttribute("data-bot-room-messages") ? height : 88;
				},
			},
			scrollHeight: { configurable: true, get: () => content },
			scrollTop: {
				configurable: true,
				get(this: HTMLElement) {
					return tops.get(this) ?? 0;
				},
				set(this: HTMLElement, value: number) {
					if (this.hasAttribute("data-bot-room-messages")) writes++;
					tops.set(this, Math.max(0, Math.min(value, content - height)));
				},
			},
		});
		vi.stubGlobal(
			"ResizeObserver",
			class {
				#notify: () => void;
				#targets = new Set<Element>();
				constructor(notify: () => void) {
					this.#notify = notify;
					observers.set(notify, this.#targets);
				}
				observe(target: Element) {
					this.#targets.add(target);
				}
				unobserve(target: Element) {
					this.#targets.delete(target);
				}
				disconnect() {
					observers.delete(this.#notify);
				}
			},
		);
		answer = { ...answer, rooms: [room({ messages, lastSeq: 2, ownerSeen: 2 })] };
		useBotsStore.setState({ state: answer });
		openPageTab("room", "r1");
		await draw(<PageTabArea desktopChrome />);
		await resize(scroller());
	});
	afterEach(() => {
		for (const key of ["clientHeight", "offsetHeight", "scrollHeight", "scrollTop"])
			Reflect.deleteProperty(elementPrototype, key);
		observers.clear();
		vi.unstubAllGlobals();
	});

	it("keeps the highlighted mention in view when names wrap or the menu shrinks", async () => {
		await type("@");
		await key("ArrowUp");
		const all = options().at(-1);
		if (!all?.parentElement) throw new Error("Missing everyone option");
		const list = all.parentElement;
		expect(list.parentElement?.style.maxHeight).toBe("292px");
		const reveal = vi.fn();
		all.scrollIntoView = reveal;
		await resize(list);
		height = 448;
		await resize(scroller());
		expect(list.parentElement?.style.maxHeight).toBe("440px");
		expect(reveal.mock.calls).toEqual([[{ block: "nearest" }], [{ block: "nearest" }]]);
		await key("Escape");
		expect([...observers.values()].some(targets => targets.has(list))).toBe(false);
	});

	it.each(["wheel", "touch"])("keeps following after %s input that did not move the view", async input => {
		await act(async () => {
			if (input === "wheel") sendInput("wheel", { deltaY: -1 });
			else {
				sendInput("touchstart", { touches: [{ clientX: 10, clientY: 20 }] });
				sendInput("touchmove", { touches: [{ clientX: 10, clientY: 22 }] });
				sendInput("touchend", { touches: [] });
			}
		});
		// The last scroll can echo the same offset, or never arrive at all.
		if (input === "wheel") await reportScroll(700);
		expect.soft(jumpHidden()).toBe(true);
		content += 180;
		await resize(scroller().querySelector("[role=log]"));
		expect(scroller().scrollTop).toBe(880);
	});

	it("coalesces simultaneous replies into one height read and yields to upward movement before the frame", async () => {
		const ask = post(3, "owner", "go", [turn("ada", "asked"), turn("rex", "asked")]);
		await draw(<BotRoom room={room({ messages: [...messages, ask], lastSeq: 3, ownerSeen: 3 })} />);
		await nextFrame();
		await resize(scroller());
		const frames: FrameRequestCallback[] = [];
		vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) => frames.push(cb));
		const reads = vi.fn(() => content);
		Object.defineProperty(scroller(), "scrollHeight", { configurable: true, get: reads });
		const push = (at: number) =>
			live({
				room: "r1",
				live: ["ada", "rex"].map(bot => ({ bot, tabId: bot, phase: "writing" as const, at, text: "x" })),
			});
		const paint = () =>
			act(async () => {
				for (const cb of frames.splice(0)) cb(0);
			});
		content += 100;
		await push(0);
		await push(1);
		expect(reads).not.toHaveBeenCalled();
		await paint();
		expect(reads).toHaveBeenCalledTimes(1);
		expect(scroller().scrollTop).toBe(800);
		content += 100;
		await push(2);
		sendInput("wheel", { deltaY: -180 });
		scroller().scrollTop = 620;
		const before = writes;
		await paint();
		expect(writes).toBe(before);
		expect(scroller().scrollTop).toBe(620);
	});

	it("keeps the reader on failure and follows each successful send, including a retry", async () => {
		await scroll(210);
		await type("Try again");
		command.mockRejectedValueOnce(new Error("offline"));
		await key("Enter");
		expect(scroller().scrollTop).toBe(210);
		await key("Enter");
		expect(scroller().scrollTop).toBe(700);
		await scroll(340);
		content += 110;
		const incoming = [...messages, post(3, "owner", "From another tab")];
		await act(async () =>
			useBotsStore.setState({ state: { ...answer, rooms: [room({ messages: incoming, lastSeq: 3 })] } }),
		);
		expect(scroller().scrollTop).toBe(340);
		await type("Next");
		await click(button("Send"));
		expect(scroller().scrollTop).toBe(810);
	});

	it.each(["local", "mini", "scroll", "reopen"])("handles a committed post before its reply (%s)", async scenario => {
		const device = scenario === "mini" ? "mini" : undefined;
		const publish = (posts: RoomMessage[]) =>
			draw(<BotRoom room={room({ device, messages: posts, lastSeq: posts.length, ownerSeen: posts.length })} />);
		await publish(messages);
		await resize(scroller());
		await scroll(210);
		const sent = Promise.withResolvers<BotsState>();
		command.mockReturnValueOnce(sent.promise);
		await type("Check");
		await key("Enter");
		const request = command.mock.lastCall?.[0];
		if (request?.action !== "roomPost") throw new Error("Missing post");
		expect($("[data-bot-room-sending]")).not.toBeNull();
		expect(scroller().scrollTop).toBe(210);
		const other = [...messages, post(3, "owner", "Check")];
		content += 100;
		await publish(other);
		expect(scroller().scrollTop).toBe(210);
		if (scenario === "reopen") {
			await draw(<BotRoom room={room({ id: "other", messages })} />);
			await publish(other);
			await resize(scroller());
		}
		const place = scenario === "scroll" ? 180 : 210;
		// The browser may not have delivered the scroll event yet.
		if (scenario === "scroll") tops.set(scroller(), 180);
		const mine = { ...post(4, "owner", "Check", [turn("ada", "asked")]), id: request.messageId };
		content += 100;
		await publish([...other, mine]);
		const follow = scenario === "local" || scenario === "mini";
		expect($("[data-bot-room-sending]")).toBeNull();
		expect(scroller().scrollTop).toBe(follow ? 900 : place);
		content += 100;
		await publish([...other, mine, post(5, "ada", "Done")]);
		expect(scroller().scrollTop).toBe(follow ? 1000 : place);
		if (follow) await scroll(390);
		const before = writes;
		await act(async () => sent.resolve(answer));
		expect(writes).toBe(before);
		expect(scroller().scrollTop).toBe(follow ? 390 : place);
	});

	it("does not jump a reopened room when a previous view's post succeeds", async () => {
		const sent = Promise.withResolvers<BotsState>();
		command.mockReturnValueOnce(sent.promise);
		await scroll(310);
		await type("Sending");
		await key("Enter");
		await leave();
		await show();
		await resize(scroller());
		await act(async () => sent.resolve(answer));
		expect(scroller().scrollTop).toBe(310);
	});

	it.each(["wheel", "touch"])("respects a %s scroll while the post is awaiting confirmation", async input => {
		const sent = Promise.withResolvers<BotsState>();
		command.mockReturnValueOnce(sent.promise);
		await type("Wait for confirmation");
		await key("Enter");
		if (input === "wheel") sendInput("wheel", { deltaY: -280 });
		else {
			sendInput("touchstart", { touches: [{ clientX: 10, clientY: 20 }] });
			sendInput("touchmove", { touches: [{ clientX: 10, clientY: 180 }] });
		}
		// A live update can arrive before the touch scroll event.
		if (input === "touch") scroller().scrollTop = 420;
		else await reportScroll(420);
		await act(async () => sent.resolve(answer));
		content += 120;
		await resize(scroller().querySelector("[role=log]"));
		expect(scroller().scrollTop).toBe(420);
	});

	it("keeps following a paired group's posts, empty thinking row, stream and late card after sending", async () => {
		const update = (posts: RoomMessage[]) =>
			draw(
				<BotRoom
					room={room({ device: "mini", messages: posts, lastSeq: posts.length, ownerSeen: posts.length })}
				/>,
			);
		await update(messages);
		await resize(scroller());
		await scroll(210);
		await type("Make two bots");
		await key("Enter");
		expect(command).toHaveBeenCalledWith(expect.objectContaining({ action: "roomPost", device: "mini" }));
		expect(scroller().scrollTop).toBe(700);
		await scroll(700);
		content += 90;
		const asked = post(3, "owner", "Make two bots", [turn("ada", "asked")]);
		await update([...messages, asked]);
		expect(scroller().scrollTop).toBe(790);
		const member = { bot: "ada", tabId: "a", at: 0 };
		const source = { room: "r1", device: "mini" };
		content += 52;
		await live({ ...source, live: [{ ...member, phase: "thinking", text: "" }] });
		expect($("[data-bot-room-doing]")?.textContent).toContain("Thinking");
		await nextFrame();
		expect(scroller().scrollTop).toBe(842);
		content += 120;
		await live({ ...source, live: [{ ...member, phase: "writing", text: "Here they are" }] });
		await nextFrame();
		expect(scroller().scrollTop).toBe(962);
		content += 80;
		await update([...messages, asked, post(4, "rex", "Update")]);
		expect(scroller().scrollTop).toBe(1042);
		content += 200;
		await resize(scroller().querySelector("[role=log]"));
		expect(scroller().scrollTop).toBe(1242);
		expect(jumpHidden()).toBe(true);
	});

	it.each(["scroll", "resize"])(
		"follows a new post when the reader just reached the old bottom, %s first",
		async first => {
			const box = scroller();
			await scroll(320);
			box.scrollTop = 700;
			content += 110;
			if (first === "scroll") await scroll(700);
			await resize(box.querySelector("[role=log]"));
			expect(box.scrollTop).toBe(810);
			expect(jumpHidden()).toBe(true);
		},
	);

	it.each(["layout", "wheel", "scrollbar"])("recognizes a partial clamp during card reflow (%s)", async source => {
		const box = scroller();
		if (source === "wheel") sendInput("wheel", { deltaY: -96 });
		if (source === "scrollbar") sendInput("pointerdown", { pointerType: "mouse" });
		// A placeholder shrank by 96px, then the image added 31px before the scroll event.
		content = 935;
		await reportScroll(604);
		await resize(box.querySelector("[role=log]"));
		expect(box.scrollTop).toBe(source === "layout" ? 635 : 604);
		content += 120;
		await resize(box.querySelector("[role=log]"));
		expect(box.scrollTop).toBe(source === "layout" ? 755 : 604);
	});

	it.each([1000, 1160])("keeps following when a clamp and a replacement leave %i px of content", async size => {
		content = size;
		await reportScroll(604.8);
		expect(scroller().scrollTop).toBe(size - height);
		content += 120;
		await resize(scroller().querySelector("[role=log]"));
		expect(scroller().scrollTop).toBe(size + 120 - height);
	});

	it("ignores elastic overscroll settling back at the bottom before an image loads", async () => {
		await reportScroll(716);
		await reportScroll(700);
		content += 230;
		await resize(scroller().querySelector("[role=log]"));
		expect(scroller().scrollTop).toBe(930);
		expect(jumpHidden()).toBe(true);
	});

	it.each(["wheel", "touch", "ArrowUp", "scrollbar"])(
		"yields to half a pixel of %s movement during a reply",
		async input => {
			const asked = post(3, "owner", "go", [turn("ada", "asked")]);
			await draw(<BotRoom room={room({ messages: [...messages, asked], lastSeq: 3 })} />);
			const push = (at: number) =>
				live({ room: "r1", live: [{ bot: "ada", tabId: "a", phase: "writing", at, text: "x" }] });
			await push(0);
			await nextFrame();
			await resize(scroller());
			if (input === "wheel") sendInput("wheel", { deltaY: -0.5 });
			if (input === "ArrowUp") sendInput("keydown", { key: input });
			if (input === "scrollbar") sendInput("pointerdown", { pointerType: "mouse" });
			if (input === "touch") {
				sendInput("touchstart", { touches: [{ clientX: 10, clientY: 20 }] });
				sendInput("touchmove", { touches: [{ clientX: 10, clientY: 21 }] });
			}
			await reportScroll(699.5);
			content += 120;
			await push(1);
			await nextFrame();
			await resize(scroller().querySelector("[role=log]"));
			expect(scroller().scrollTop).toBe(699.5);
		},
	);

	it("lets a reader move away and return in fractional steps", async () => {
		await scroll(699.5);
		await scroll(699);
		await scroll(698.5);
		content += 60;
		await resize(scroller().querySelector("[role=log]"));
		expect(scroller().scrollTop).toBe(698.5);
		expect(jumpHidden()).toBe(false);
		await scroll(711.5);
		await scroll(712);
		expect(jumpHidden()).toBe(true);
		content += 100;
		await resize(scroller().querySelector("[role=log]"));
		expect(scroller().scrollTop).toBe(860);
	});

	it("resumes when the viewport reaches the exact bottom without clamping the reading position", async () => {
		await scroll(250);
		height = 750;
		await resize(scroller());
		expect(jumpHidden()).toBe(true);
		content += 100;
		await resize(scroller().querySelector("[role=log]"));
		expect(scroller().scrollTop).toBe(350);
	});

	it("hides the jump when a taller viewport reaches the reader, even with no scrollbar", async () => {
		await scroll(200);
		expect(jumpHidden()).toBe(false);
		height = 752;
		await resize(scroller());
		expect(jumpHidden()).toBe(true);
		height = content;
		await reportScroll(0);
		await resize(scroller());
		expect(jumpHidden()).toBe(true);
		height = 300;
		await resize(scroller());
		expect(scroller().scrollTop).toBe(200);
		expect(jumpHidden()).toBe(false);
	});

	it("returns to the latest post before paint and follows late cards and a shrinking viewport", async () => {
		expect(scroller().scrollTop).toBe(700);
		await leave();
		expect($("[data-bot-room-messages]")).toBeNull();
		content = 1200;
		await show();
		expect(scroller().scrollTop).toBe(900);
		// The posts collapse and regain the same height before the very first ResizeObserver delivery.
		await reportScroll(0);
		await resize(scroller());
		expect(scroller().scrollTop).toBe(900);
		// Layout briefly clamps the view. Its scroll event sees the new card before the resize delivery.
		content = 1600;
		await reportScroll(0);
		await resize($("[data-bot-room-messages] [role=log]"));
		expect(scroller().scrollTop).toBe(1300);
		height = 200;
		await resize(scroller());
		expect(scroller().scrollTop).toBe(1400);
	});

	it("keeps the visible rows when the 25th post enables virtualization", async () => {
		const history = Array.from({ length: 25 }, (_, i) => post(i + 1, "ada", `Answer ${i + 1}`));
		const update = (count: number) => {
			content = count * 108; // 88px row and 20px gap
			return draw(<BotRoom room={room({ messages: history.slice(0, count), lastSeq: count, ownerSeen: count })} />);
		};
		await update(24);
		await resize(scroller());
		await scroll(19 * 108);
		const row = $('[data-bot-room-post="20"]');
		expect(row).not.toBeNull();
		const before = writes;
		await update(25);
		expect($('[data-bot-room-post="20"]')).toBe(row);
		expect($('[data-bot-room-post="1"]')).toBeNull();
		expect(scroller().scrollTop).toBe(19 * 108);
		expect(writes).toBe(before);
	});

	it("keeps only the tail and overscan when a live answer fills the viewport (#1320)", async () => {
		const history = Array.from({ length: 200 }, (_, i) => post(i + 1, "ada", `Answer ${i + 1}`));
		height = 1080;
		content = history.length * 108 + 1200; // The live answer follows the virtualized posts.
		await draw(<BotRoom room={room({ messages: history, lastSeq: 200, ownerSeen: 200 })} />);
		const follow = async () => {
			await resize(scroller());
			await act(async () => {
				scroller().dispatchEvent(new Event("scroll") as never);
			});
			expect(scroller().scrollTop).toBe(content - height);
		};
		await follow();
		expect($$("[data-bot-room-post]")).toHaveLength(9);
		expect($('[data-bot-room-post="200"]')).not.toBeNull();
		content -= 1200;
		await follow();
		expect($('[data-bot-room-post="191"]')).not.toBeNull();
	});

	it("windows a long log with one fold observer and restores a reader away from the live edge", async () => {
		const history = Array.from({ length: 200 }, (_, i) =>
			post(i + 1, "ada", "@Rex hello\nnext\nmore", [turn("rex", "passed")]),
		);
		content = 21600;
		await act(async () =>
			useBotsStore.setState({
				state: { ...answer, rooms: [room({ messages: history, lastSeq: 200, ownerSeen: 200 })] },
			}),
		);
		await resize(scroller());
		const rows = () => $$("[data-bot-room-post]");
		expect(rows().length).toBeLessThan(32);
		expect(rows().at(-1)?.getAttribute("data-bot-room-post")).toBe("200");
		const folds = [...observers.values()].filter(set => [...set].some(el => el.classList.contains("omp-room-fold")));
		expect(folds).toHaveLength(1);
		expect(folds[0].size).toBe(rows().length);
		const move = (top: number) =>
			act(async () => {
				sendInput("wheel", { deltaY: top - scroller().scrollTop });
				tops.set(scroller(), top);
				scroller().dispatchEvent(new Event("scroll") as never);
			});
		const toggle = () => $('[data-bot-room-post="200"] [data-bot-room-fold]');
		await click(toggle());
		await move(5400);
		expect($('[data-bot-room-post="51"]')).not.toBeNull();
		expect($('[data-bot-room-post="200"]')).toBeNull();
		// A turn changed while its post was outside the window.
		const updated = history.with(199, { ...history[199], turns: [turn("rex", "replied")] });
		await act(async () =>
			useBotsStore.setState({
				state: { ...answer, rooms: [room({ messages: updated, lastSeq: 200, ownerSeen: 200 })] },
			}),
		);
		await move(content - height);
		expect(toggle()?.getAttribute("aria-expanded")).toBe("true");
		await move(5400);
		await leave();
		await show();
		expect(scroller().scrollTop).toBe(5400);
		expect($('[data-bot-room-post="51"]')).not.toBeNull();
		const before = writes;
		await resize(scroller());
		expect(writes).toBe(before);
		await click($("[data-jump-to-latest]"));
		expect(scroller().scrollTop).toBe(content - height);
		expect(rows().at(-1)?.getAttribute("data-bot-room-post")).toBe("200");
	});

	it("remembers a reader across unmounts without marking new posts read, then follows a jump", async () => {
		await scroll(420);
		await leave();
		answer = {
			...answer,
			rooms: [room({ messages: [...messages, post(3, "rex", "New")], lastSeq: 3, ownerSeen: 2 })],
		};
		useBotsStore.setState({ state: answer });
		content = 1300;
		await show();
		expect(scroller().scrollTop).toBe(420);
		expect(command).not.toHaveBeenCalled();
		await click($("[data-bot-room] [data-jump-to-latest]"));
		expect(scroller().scrollTop).toBe(1000);
		expect(command.mock.calls).toEqual([[{ action: "roomSeen", id: "r1", seq: 3 }]]);
		await leave();
		await show();
		expect(scroller().scrollTop).toBe(1000);
	});

	it("keeps a restored offset even when the first layout is too short to reach it", async () => {
		await scroll(510);
		await leave();
		content = 460;
		await show();
		expect(scroller().scrollTop).toBe(160);
		expect(jumpHidden()).toBe(true);
		await reportScroll(160); // The browser reports the clamped write as a scroll at the end.
		content = 1200;
		await resize(scroller().querySelector("[role=log]"));
		expect(scroller().scrollTop).toBe(510);
		expect(jumpHidden()).toBe(false);
	});

	it("does not confuse the browser clamping a shorter log with the reader returning to the end", async () => {
		await scroll(420);
		content = 600;
		await reportScroll(300);
		expect(jumpHidden()).toBe(true);
		await resize(scroller().querySelector("[role=log]"));
		content = 1200;
		await resize(scroller().querySelector("[role=log]"));
		expect(scroller().scrollTop).toBe(420);
	});

	it("takes the last movement when the tab switches before its scroll event", async () => {
		sendInput("wheel", { deltaY: -430 });
		scroller().scrollTop = 270;
		// AppShell reveals the session above the room before removing the room.
		height = 125;
		await leave();
		height = 300;
		await show();
		expect(scroller().scrollTop).toBe(270);
		await resize(scroller());
		scroller().scrollTop = 700;
		height = 125;
		await leave();
		height = 300;
		content = 1300;
		await show();
		expect(scroller().scrollTop).toBe(1000);
	});

	it("holds the same post when a picture loads above it", async () => {
		const box = scroller();
		let second = 300;
		const [first, next] = $$("[data-bot-room-post]");
		Object.assign(first, { getBoundingClientRect: () => ({ bottom: second - box.scrollTop }) });
		Object.assign(next, {
			getBoundingClientRect: () => ({ top: second - box.scrollTop, bottom: content - box.scrollTop }),
		});
		await scroll(380);
		second += 110;
		content += 110;
		await resize(box.querySelector("[role=log]"));
		expect(box.scrollTop).toBe(490);
	});

	it("keeps the reader's movement when posts grow in the same frame as a scroll", async () => {
		const box = scroller();
		const log = box.querySelector("[role=log]");
		await scroll(420);
		content += 120;
		await scroll(350);
		await resize(log);
		expect(box.scrollTop).toBe(350);
		// A resize can also run before the browser delivers the next scroll event.
		content += 60;
		box.scrollTop = 395;
		await resize(log);
		expect(box.scrollTop).toBe(395);
		await leave();
		await show();
		expect(scroller().scrollTop).toBe(395);
	});

	it.each(["scroll", "live answer"])("lets a reader leave the bottom during streaming, %s first", async first => {
		const asked = post(3, "owner", "go", [turn("ada", "asked")]);
		const writing = room({ messages: [...messages, asked], lastSeq: 3, ownerSeen: 3 });
		await act(async () => useBotsStore.setState({ state: { ...answer, rooms: [writing] } }));
		const push = (at: number) =>
			live({ room: "r1", live: [{ bot: "ada", tabId: "a", phase: "writing", at, text: "x" }] });
		const box = scroller();
		expect(box.scrollTop).toBe(700);
		content += 140;
		sendInput("wheel", { deltaY: -95 });
		box.scrollTop = 605;
		const before = writes;
		if (first === "scroll") await reportScroll(605);
		await push(0);
		expect(box.scrollTop).toBe(605);
		await resize(box.querySelector("[role=log]"));
		expect(box.scrollTop).toBe(605);
		if (first === "live answer") await reportScroll(605);
		content += 90;
		await push(1);
		await resize(box.querySelector("[role=log]"));
		expect($('[data-bot-room-live="ada"]')?.textContent).toContain("xx");
		expect(box.scrollTop).toBe(605);
		expect(writes - before).toBe(0);
		expect(jumpHidden()).toBe(false);
	});

	it.each(["wheel", "touch", "Home"])(
		"honors %s input that takes the reader all the way to zero as the log grows",
		async input => {
			const box = scroller();
			await act(async () => {
				if (input === "wheel") sendInput("wheel", { deltaY: -800 });
				if (input === "Home") sendInput("keydown", { key: "Home" });
				if (input === "touch") {
					sendInput("touchstart", { touches: [{ clientX: 10, clientY: 20 }] });
					sendInput("touchmove", { touches: [{ clientX: 10, clientY: 180 }] });
				}
			});
			if (input === "wheel") await reportScroll(700); // An earlier write's scroll event can arrive first.
			content += 120;
			await reportScroll(0);
			await resize(box.querySelector("[role=log]"));
			expect(box.scrollTop).toBe(0);
		},
	);

	it("keeps following on zoom, horizontal swipes and input inside a nested scroll area", async () => {
		vi.stubGlobal("getComputedStyle", () => ({ overflowY: "auto", overscrollBehaviorY: "contain" }));
		await act(async () => {
			sendInput("wheel", { deltaY: -40, ctrlKey: true });
			sendInput("touchstart", { touches: [{ clientX: 10, clientY: 20 }] });
			sendInput("touchmove", { touches: [{ clientX: 110, clientY: 25 }] });
			sendInput("wheel", { deltaY: -40 }, $$("[data-bot-room-post]")[0]);
		});
		content += 120;
		await resize(scroller().querySelector("[role=log]"));
		expect(scroller().scrollTop).toBe(820);
	});

	it("lets even a short upward scroll leave the tail and does not snap a returning scroll", async () => {
		const box = scroller();
		await scroll(692);
		expect(jumpHidden()).toBe(true);
		content += 16;
		await resize(box.querySelector("[role=log]"));
		expect(box.scrollTop).toBe(692);
		await scroll(710);
		await resize(box.querySelector("[role=log]"));
		expect(box.scrollTop).toBe(710);
		content += 100;
		await resize(box.querySelector("[role=log]"));
		expect(box.scrollTop).toBe(816);
	});

	it("keeps separate places in same-named tabs on two computers", async () => {
		const local = room({ messages, lastSeq: 2 });
		const remote = { ...local, device: "mini" };
		await act(async () => useBotsStore.setState({ state: { ...answer, rooms: [local, remote] } }));
		await scroll(170);
		await show("mini\0r1");
		expect(scroller().scrollTop).toBe(700);
		await resize(scroller());
		await scroll(360);
		await show();
		expect(scroller().scrollTop).toBe(170);
		await show("mini\0r1");
		expect(scroller().scrollTop).toBe(360);
	});

	it.each([700, 285, 0])("disregards zero-sized hidden layout and restores a view left at %i", async top => {
		const box = scroller();
		await scroll(top);
		box.hidden = true;
		height = content = 0;
		await resize(box);
		await reportScroll(0);
		box.hidden = false;
		height = 350;
		content = 1400;
		await resize(box);
		expect(box.scrollTop).toBe(top === 700 ? 1050 : top);
		content = 1600;
		await resize(box.querySelector("[role=log]"));
		expect(box.scrollTop).toBe(top === 700 ? 1250 : top);
	});
});

/** Notes what each frame reads of Ada in the room `id`. */
function LiveReader({ id, seen }: { id: string; seen: string[] }) {
	seen.push(`${id}:${useLiveRoom({ id }, live => live.ada?.text ?? "")}`);
	return null;
}

describe("a room's live answers", () => {
	it("holds a quiet retry without changing the offset of the next delta, and keeps explanations", async () => {
		const ask = post(1, "owner", "go", [turn("ada", "asked")]);
		await draw(<BotRoom room={room({ messages: [ask], lastSeq: 1, ownerSeen: 1 })} />);
		const push = (text: string, at = 0) =>
			live({ room: "r1", live: [{ bot: "ada", tabId: "a", phase: "writing", at, text }] });
		const prefix = "NO_REPLY回归 Wait";
		await push("NO_RE");
		expect($("[data-bot-room-live] .omp-room-text")).toBeNull();
		await push(prefix.slice(5), 5);
		expect($("[data-bot-room-live] .omp-room-text")).toBeNull();
		await push(".`NO_REPLY`.NO_REPLY", prefix.length);
		expect($("[data-bot-room-live] .omp-room-text")).toBeNull();
		expect(watchRoom).toHaveBeenCalledTimes(1);
		await push("NO_REPLY 규칙을 수정했습니다.");
		expect($("[data-bot-room-live] .omp-room-text")?.textContent).toContain("NO_REPLY 규칙을 수정했습니다.");
	});

	it("adds each push from where it starts and asks again when one was missed", () => {
		const row = { tabId: "t", phase: "writing" as const };
		const first = applyRoomLive({}, { room: "r1", reset: true, live: [{ ...row, bot: "ada", at: 0, text: "He" }] });
		expect(first?.ada.text).toBe("He");
		const more = applyRoomLive(first ?? {}, { room: "r1", live: [{ ...row, bot: "ada", at: 2, text: "llo" }] });
		expect(more?.ada.text).toBe("Hello");
		expect(applyRoomLive(more ?? {}, { room: "r1", live: [{ ...row, bot: "ada", at: 9, text: "?" }] })).toBeNull();
		expect(applyRoomLive(more ?? {}, { room: "r1", ended: ["ada"] })).toEqual({});
		expect(applyRoomLive(more ?? {}, { room: "r1", reset: true, live: [] })).toEqual({});
	});

	it("keeps every touch suggestion above the room field, even when there is only one", async () => {
		const shell = await import("../../../hooks/use-shell-mode");
		const input = vi.spyOn(shell, "useShellInput").mockReturnValue("touch");
		try {
			await draw(<BotRoom room={room({ lastSeq: 2 })} />);
			const placeholder = box()?.getAttribute("placeholder");
			for (const candidates of [["Check edge cases"], ["Check edge cases", "Show the diff", "Add tests"]]) {
				await live({ room: "r1", reset: true, suggestion: { seq: 2, candidates } });
				expect(box()?.getAttribute("placeholder")).toBe(placeholder);
				expect($("[data-next-accept], .omp-prompt-hint")).toBeNull();
				expect($$("[data-next-chip]").map(chip => chip.textContent)).toEqual(candidates);
			}
			await click($("[data-next-chip]"));
			expect((box() as HTMLTextAreaElement).value).toBe("Check edge cases");
		} finally {
			await type("");
			input.mockRestore();
		}
	});

	it("shows only the completed room reply’s suggestions and fills the draft without posting", async () => {
		const messages = [post(1, "owner", "Plan?", [turn("ada", "replied")]), post(2, "ada", "Ready.")];
		const completed = room({ messages, lastSeq: 2 });
		await draw(<BotRoom room={completed} />);
		const suggestion = { seq: 2, candidates: ["Check edge cases", "Show the diff"] };
		await live({ room: "r1", device: "another", suggestion });
		await live({ room: "r1", suggestion: { ...suggestion, seq: 1 } });
		expect($("[data-next-chip]")).toBeNull();
		await live({ room: "r1", reset: true, suggestion });
		expect($$("[data-next-chip]")).toHaveLength(1);
		expect(box()?.getAttribute("placeholder")).toBe("Check edge cases");
		await key("Tab");
		expect((box() as HTMLTextAreaElement).value).toBe("Check edge cases");
		await type("");
		await click($("[data-next-chip]"));
		expect((box() as HTMLTextAreaElement).value).toBe("Show the diff");
		await type("");
		await key("¡", { altKey: true, code: "Digit1" });
		expect((box() as HTMLTextAreaElement).value).toBe("Check edge cases");
		expect(command.mock.calls.some(([request]) => request.action === "roomPost")).toBe(false);
		await type("");
		await draw(<BotRoom room={{ ...completed, lastSeq: 3 }} />);
		expect($("[data-next-chip]")).toBeNull();
		await live({ room: "r1", suggestion: { ...suggestion, seq: 3 } });
		expect($$("[data-next-chip]")).toHaveLength(1);
		await live({ room: "r1", suggestion: null });
		expect($("[data-next-chip]")).toBeNull();
	});

	it("draws every member at work side by side as it writes", async () => {
		await draw(
			<BotRoom room={room({ messages: [post(1, "owner", "go", [turn("ada", "asked"), turn("rex", "asked")])] })} />,
		);
		expect(watchRoom.mock.calls).toEqual([["r1", undefined]]);
		expect($$("[data-bot-room-live]").map(row => row.getAttribute("data-bot-room-live"))).toEqual(["ada", "rex"]);
		expect($("[data-bot-room-activity]")?.textContent).toBe("");
		expect($("[data-bot-room-live] [data-working-arc]")).toBeNull();
		await live({
			room: "r1",
			reset: true,
			live: [
				{ bot: "ada", tabId: "a", phase: "writing", at: 0, text: "First" },
				{ bot: "rex", tabId: "b", phase: "tool", tool: "bash", at: 0, text: "" },
			],
		});
		await live({ room: "r1", live: [{ bot: "ada", tabId: "a", phase: "writing", at: 5, text: " words" }] });
		expect($("[data-bot-room-activity]")?.textContent).toBe("Ada, Rex answering");
		expect($$("[data-bot-room-live] [data-working-arc]").length).toBe(2);
		await live({ room: "elsewhere", reset: true, live: [] });
		expect($('[data-bot-room-live="ada"]')?.textContent).toContain("First words");
		expect($('[data-bot-room-live="rex"] [data-bot-room-doing]')?.textContent).toContain("Using bash");
		// A push that skipped some of the text is not drawn; the room is asked for whole.
		await live({ room: "r1", live: [{ bot: "ada", tabId: "a", phase: "writing", at: 99, text: "x" }] });
		expect(watchRoom.mock.calls).toEqual([
			["r1", undefined],
			["r1", undefined],
		]);
		expect($('[data-bot-room-live="ada"]')?.textContent).toContain("First words");
	});

	it.each(["replied", "stopped", "failed"] as const)(
		"removes a hidden member's live row when it is %s",
		async state => {
			const active = () => $('[data-bot-room-live="ada"] [data-working-arc="turn"]');
			const question = post(1, "owner", "go", [turn("ada", "asked", { delivered: true })]);
			const group = room({ messages: [question] });
			await draw(<BotRoom room={group} />);
			const path = group.threads.ada;
			const update = (patch: Partial<SessionSummary>) =>
				act(async () =>
					useHostedSessionsStore.setState({
						summaries: { "": { version: "v", sessions: [{ ...summary(path), ...patch }] } },
					}),
				);
			expect(active()).toBeNull();
			await update({});
			expect(active()).not.toBeNull();
			expect(useTabsStore.getState().tabs).toHaveLength(0);
			// A buffered phase from this same tab must not outrank its latest status.
			await live({ room: "r1", live: [{ bot: "ada", tabId: path, phase: "thinking", at: 0, text: "" }] });
			for (const held of [
				{ awaitingConnection: true },
				{ settling: true },
				{ status: "starting", queued: true },
				{ status: "waiting" },
				{ status: "error" },
				{ status: "exited" },
				{ status: "ready" },
			] as const) {
				await update(held);
				expect(active()).toBeNull();
				expect($("[data-bot-room-activity]")?.textContent).toBe("");
			}
			await update({});
			expect(active()).not.toBeNull();
			const done = post(1, "owner", "go", [turn("ada", state)]);
			const messages = state === "replied" ? [done, post(2, "ada", "Here is the answer")] : [done];
			await draw(<BotRoom room={room({ messages })} />);
			expect($("[data-bot-room-live]")).toBeNull();
			expect(button("Stop all")).toBeUndefined();
			if (state === "replied") expect($('[data-bot-room-post="2"]')?.textContent).toContain("Here is the answer");
		},
	);

	it("preserves whitespace only for unfinished display math in a streaming reply", async () => {
		const ask = post(1, "owner", "go", [turn("ada", "asked")]);
		await draw(<BotRoom room={room({ messages: [ask], lastSeq: 1, ownerSeen: 1 })} />);
		const push = (text: string) =>
			live({ room: "r1", reset: true, live: [{ bot: "ada", tabId: "a", phase: "writing", at: 0, text }] });
		await push("- first\n- second");
		expect($$("[data-bot-room-live] .omp-streaming-block li")).toHaveLength(2);
		expect($("[data-bot-room-live] .omp-streaming-tail")).toBeNull();
		expect($("[data-bot-room-live] .omp-streaming-tail--markdown")).toBeNull();
		await push("$$\nx + y");
		expect($("[data-bot-room-live] .omp-streaming-tail")?.textContent).toBe("$$\nx + y");
	});

	it("keeps posted rows on a read receipt and completed Markdown blocks as the tail changes", async () => {
		const messages = [post(1, "ada", "Earlier"), post(2, "owner", "go", [turn("ada", "asked")])];
		const group = room({ messages, lastSeq: 2, ownerSeen: 1 });
		await draw(<BotRoom room={group} />);
		const body = vi.spyOn(await import("./room-recipients"), "askedBy");
		try {
			await draw(<BotRoom room={{ ...group, ownerSeen: 2 }} />);
			const push = (text: string) =>
				live({ room: "r1", reset: true, live: [{ bot: "ada", tabId: "a", phase: "writing", at: 0, text }] });
			await push("**Done**\n\nTail");
			const block = $("[data-bot-room-live] strong");
			expect(block?.textContent).toBe("Done");
			await push("**Done**\n\nTail grows");
			expect($("[data-bot-room-live] strong")).toBe(block);
			expect($("[data-bot-room-live]")?.textContent).toContain("Tail grows");
			await push("**Edit**\n\nNew");
			expect($("[data-bot-room-live] strong")?.textContent).toBe("Edit");
			expect(body).not.toHaveBeenCalled();
		} finally {
			body.mockRestore();
		}
	});

	it("draws only the member writing, without revisiting the 200 posts on each push", async () => {
		// A Profiler around the room would also count its live children. Each of these runs once in the
		// corresponding component's body. Count indexed reads too, including searches for prior hand-offs.
		const chat = vi.spyOn(await import("./room-opened"), "useOpened");
		const postBody = vi.spyOn(await import("./room-recipients"), "askedBy");
		const working = vi.spyOn(await import("./member-state"), "memberDoing");
		const focus = vi.spyOn(HTMLElement.prototype, "focus");
		try {
			const history = Array.from({ length: 200 }, (_, i) => post(i + 1, "owner", `Question ${i + 1}`));
			history[199].root = 200;
			history[199].turns.push(turn("ada", "asked"), turn("rex", "asked"));
			let reads = 0;
			const messages = new Proxy(history, {
				get(target, key, receiver) {
					if (typeof key === "string" && Number.isInteger(Number(key))) reads++;
					return Reflect.get(target, key, receiver);
				},
			});
			await draw(<BotRoom room={room({ messages, lastSeq: 200 })} />);
			expect(chat).toHaveBeenCalled();
			const mounted = $$("[data-bot-room-post]");
			expect(mounted.length).toBeLessThan(32);
			expect(mounted.at(-1)?.getAttribute("data-bot-room-post")).toBe("200");
			expect(postBody).toHaveBeenCalledTimes(mounted.length);
			expect(reads).toBeGreaterThanOrEqual(200);
			const input = box();
			if (!input) throw new Error("Missing composer");
			await type("@Re");
			const option = input.getAttribute("aria-activedescendant");
			expect(option).toBeTruthy();
			chat.mockClear();
			postBody.mockClear();
			working.mockClear();
			focus.mockClear();
			reads = 0;
			for (let at = 0; at < 100; at++)
				await live({ room: "r1", live: [{ bot: "ada", tabId: "a", phase: "writing", at, text: "x" }] });
			expect($('[data-bot-room-live="ada"]')?.textContent).toContain("x".repeat(100));
			expect(box()).toBe(input);
			expect(focus).not.toHaveBeenCalled();
			expect(Reflect.get(input, "value")).toBe("@Re");
			expect(input.getAttribute("aria-activedescendant")).toBe(option);
			expect({
				chat: chat.mock.calls.length,
				posts: postBody.mock.calls.length,
				working: working.mock.calls.length,
				reads,
			}).toEqual({ chat: 0, posts: 0, working: 100, reads: 0 });
			expect(working.mock.calls.every(([, row]) => row?.tabId === "a")).toBe(true);
			await type("");
			expect(chat).not.toHaveBeenCalled();
		} finally {
			chat.mockRestore();
			postBody.mockRestore();
			working.mockRestore();
			focus.mockRestore();
		}
	});

	it("says whose message a member works on, the owner's before reports that still wait", async () => {
		const report = { ...post(1, "rex", "done", [turn("ada", "asked")]), name: "Rex" };
		const ask = post(2, "owner", "now?", [turn("ada", "asked")]);
		const thinking = async (messages: RoomMessage[]) => {
			await draw(<BotRoom room={room({ messages, lastSeq: 2 })} />);
			await live({
				room: "r1",
				reset: true,
				live: [{ bot: "ada", tabId: "t", phase: "thinking", at: 0, text: "" }],
			});
		};
		const doing = () => $('[data-bot-room-live="ada"] [data-bot-room-doing]')?.textContent;
		await thinking([report, ask]);
		// Neither reached its chat yet: the owner's is the next one.
		expect(openRoomTurns(room({ messages: [report, ask] })).get("ada")?.message.seq).toBe(2);
		expect(doing()).toContain("Thinking");
		await thinking([report, { ...ask, turns: [turn("ada", "asked", { delivered: true })] }]);
		expect(doing()).toContain("On your message");
		await thinking([{ ...report, turns: [turn("ada", "asked", { delivered: true })] }, ask]);
		expect(doing()).toContain("On Rex's message");
	});

	it("ignores unrelated session updates but follows the member's run and question", async () => {
		const asked = post(1, "owner", "go", [turn("rex", "asked")]);
		const shown = room({ messages: [asked], lastSeq: 1 });
		const chat = vi.spyOn(await import("./room-opened"), "useOpened");
		try {
			await draw(<BotRoom room={shown} />);
			chat.mockClear();
			const unrelated = { id: "other", cwd: "/w", kind: "agent", status: "running", unreadDone: false } as const;
			await act(async () => useTabsStore.setState({ tabs: [{ ...unrelated, title: "New title" }] }));
			const update = (sessionPath: string, ask?: "approval") =>
				act(async () =>
					useHostedSessionsStore.setState({
						summaries: { "": { version: "v", sessions: [summary(sessionPath, ask)] } },
					}),
				);
			await update("/s/other.jsonl");
			expect(chat).not.toHaveBeenCalled();
			const activity = () => $('[data-bot-room-live="rex"] [data-bot-room-doing]')?.textContent;
			expect(activity()).toContain("Starting");
			await update(shown.threads.rex);
			expect(activity()).toContain("Thinking");
			await update(shown.threads.rex, "approval");
			expect(activity()).toContain("Waiting for you");
			expect(document.body.textContent).toContain("Rex wants your approval");
			chat.mockClear();
			await update(shown.threads.rex, "approval");
			expect(chat).not.toHaveBeenCalled();
			// The same question moves to the local card when this window picks up its tab.
			const tab = { ...unrelated, id: "rex-tab", sessionPath: shown.threads.rex };
			await act(async () => useTabsStore.setState({ tabs: [tab] }));
			expect(document.body.textContent).not.toContain("Rex wants your approval");
			await act(async () => useTabsStore.setState({ tabs: [] }));
			expect(document.body.textContent).toContain("Rex wants your approval");
			await update("/s/other.jsonl");
			expect(activity()).toContain("Starting");
		} finally {
			chat.mockRestore();
		}
	});

	it("follows growing answers only at the end and marks new posts read on jumping back", async () => {
		const asked = post(1, "owner", "go", [turn("ada", "asked")]);
		await draw(<BotRoom room={room({ messages: [asked], lastSeq: 1, ownerSeen: 1 })} />);
		const scroller = $("[data-bot-room-messages]");
		if (!scroller) throw new Error("Missing room scroller");
		Object.assign(scroller, { scrollHeight: 800, clientHeight: 300, scrollTop: 450 });
		const push = (at: number) =>
			live({ room: "r1", live: [{ bot: "ada", tabId: "a", phase: "writing", at, text: "x" }] });
		await push(0);
		await nextFrame();
		expect(scroller.scrollTop).toBe(800);
		handlers(scroller).onWheel({ currentTarget: scroller, target: scroller, deltaY: -380 });
		scroller.scrollTop = 120;
		await act(async () => handlers(scroller).onScroll({ currentTarget: scroller }));
		await push(1);
		const messages = [asked, post(2, "rex", "Update")];
		await draw(<BotRoom room={room({ messages, lastSeq: 2, ownerSeen: 1 })} />);
		expect(scroller.scrollTop).toBe(120);
		expect(command).not.toHaveBeenCalled();
		await click($("[data-jump-to-latest]"));
		expect(scroller.scrollTop).toBe(800);
		expect(command.mock.calls).toEqual([[{ action: "roomSeen", id: "r1", seq: 2 }]]);
		Object.assign(scroller, { scrollHeight: 900 });
		await push(2);
		await nextFrame();
		expect(scroller.scrollTop).toBe(900);
		expect(command).toHaveBeenCalledTimes(1);
	});

	it("never shows the room before it what another room's member was writing", async () => {
		const asked = (id: string) => room({ id, messages: [post(1, "owner", "go", [turn("ada", "asked")])] });
		await draw(<BotRoom room={asked("r1")} />);
		await live({
			room: "r1",
			reset: true,
			live: [{ bot: "ada", tabId: "a", phase: "writing", at: 0, text: "Secret of r1" }],
		});
		// What the first frame of the next room reads, before its own feed is asked for.
		const seen: string[] = [];
		await draw(
			<>
				<LiveReader id="r2" seen={seen} />
				<BotRoom room={asked("r2")} />
			</>,
		);
		expect(seen.every(line => line === "r2:")).toBe(true);
		expect($('[data-bot-room-live="ada"]')?.textContent).not.toContain("Secret");
		// Nor a push of the first room that was still on its way.
		await live({
			room: "r1",
			live: [{ bot: "ada", tabId: "a", phase: "writing", at: 12, text: "!" }],
		});
		expect($('[data-bot-room-live="ada"]')?.textContent).not.toContain("!");
	});

	it("stops one member or all of them", async () => {
		await draw(
			<BotRoom room={room({ messages: [post(1, "owner", "go", [turn("ada", "asked"), turn("rex", "asked")])] })} />,
		);
		await click(button("Stop Rex"));
		await click(button("Stop all"));
		expect(command.mock.calls.map(([request]) => request)).toEqual([
			{ action: "roomStop", id: "r1", bot: "rex" },
			{ action: "roomStop", id: "r1", bot: undefined },
		]);
	});

	it("shows only the localized notice for current and older unpublished answers", async () => {
		const notice = "No reply was posted. Ask the bot to resend just the answer.";
		const legacy = "No reply was posted. Ask the bot to send its answer again without NO_REPLY.";
		const turns = [
			turn("ada", "failed", { error: notice }),
			turn("rex", "failed", { error: legacy }),
			turn("mina", "failed", { error: "No reply was posted. Connection lost." }),
		];
		await draw(<BotRoom room={room({ messages: [post(1, "owner", "go", turns)] })} />);
		// A late draft from the member's tab must stay out of the failed turn in both languages.
		await live({
			room: "r1",
			live: [{ bot: "ada", tabId: "a", phase: "writing", at: 0, text: "Private draft NO_REPLY" }],
		});
		const output = () => $("[data-bot-room-turns]")?.textContent;
		expect(output()).toBe(`Ada ${notice}Rex ${notice}Mina No reply was posted. Connection lost.`);
		expect(container.innerHTML).not.toMatch(/Private draft|NO_REPLY/);
		await loadLocale("ko");
		await act(async () => setLanguageOverride("ko"));
		const ko = "답변이 게시되지 않았어요. 봇에게 답변만 다시 보내 달라고 요청하세요.";
		expect(output()).toBe(`Ada ${ko}Rex ${ko}Mina No reply was posted. Connection lost.`);
		expect(container.innerHTML).not.toMatch(/Private draft|NO_REPLY/);
	});

	it("says why a turn left no post, never that a bot had nothing to add, and offers no Stop once nobody answers", async () => {
		const turns = [
			turn("ada", "stopped"),
			turn("rex", "failed", { error: "Rex is paused." }),
			turn("mina", "passed"),
		];
		await draw(<BotRoom room={room({ messages: [post(1, "owner", "go", turns)] })} />);
		expect($("[data-bot-room-turns]")?.textContent).toBe("Ada StoppedRex Rex is paused.");
		expect(button("Stop all")).toBeUndefined();
		expect($("[data-bot-room-live]")).toBeNull();
		// Nobody had anything to add: the post stands alone.
		const passed = [turn("ada", "passed"), turn("mina", "passed")];
		await draw(<BotRoom room={room({ messages: [post(1, "owner", "go", passed)] })} />);
		expect($('[data-bot-room-post="1"]')?.textContent).toContain("go");
		expect($("[data-bot-room-turns]")).toBeNull();
	});

	it("keeps a saved ask out of Stop all, accepts new messages and hides account ids from older hosts", async () => {
		const old =
			"invalid session spec: account `acc_fixture` verification failed: account `acc_fixture` is not registered";
		const turns = [
			turn("ada", "asked", { delivered: true, error: "[needs_account] Connect an account for this model." }),
			turn("rex", "failed", { error: old, retryable: true }),
		];
		const saved = room({
			messages: [post(1, "owner", "go", turns), post(2, "owner", "still queued", [turn("ada", "asked")])],
		});
		await draw(<BotRoom room={saved} />);
		const waiting = $('[data-bot-room-live="ada"]');
		expect(waiting?.textContent).toContain("Settings");
		expect(waiting?.textContent).toContain("model");
		expect($("[data-bot-room-turns]")?.textContent).toContain("Settings");
		expect($("[data-bot-room]")?.textContent).not.toMatch(/acc_fixture|needs_account/);
		expect(roomWorking(useBotsStore.getState().state, saved)).toBe(false);
		expect(
			roomAnswering({ ...saved, messages: [...saved.messages, post(3, "owner", "next", [turn("mina", "asked")])] }),
		).toEqual(new Set(["mina"]));
		expect(button("Stop all")).toBeUndefined();
		expect(button("Stop Ada")).toBeUndefined();
		expect(button("Send")).toBeDefined();
		await type("another message");
		await click(button("Send"));
		expect(command).toHaveBeenCalledWith(expect.objectContaining({ action: "roomPost", text: "another message" }));
		await click(button("Retry for Rex"));
		expect(command).toHaveBeenCalledWith({ action: "roomRetry", id: "r1", seq: 1, bot: "rex" });
		await click(button("Cancel saved message for Ada"));
		expect(command).toHaveBeenCalledWith({ action: "roomStop", id: "r1", bot: "ada", seq: 1 });
	});

	it("links to the member's account settings and says a conversation is unavailable only once", async () => {
		const open = vi.spyOn(await import("../../../lib/settings-device"), "openSettingsOf").mockResolvedValue();
		try {
			const turns = [
				turn("ada", "asked", { error: "[needs_account] Connect an account." }),
				turn("rex", "failed", { error: "This session's tab is gone.", retryable: true }),
			];
			const crew = room({ messages: [post(1, "owner", "go", turns)] });
			await draw(<BotRoom room={crew} />);
			await click(button("Settings › Accounts"));
			await vi.waitFor(() => expect(open).toHaveBeenCalledWith(undefined, "accounts"));
			expect($("[data-bot-room-turns]")?.textContent).toBe("Rex The conversation is unavailable.Retry");
		} finally {
			open.mockRestore();
		}
	});

	it("keeps sign-in and closed-tab waits distinct and never retries an ambiguous outcome", async () => {
		const turns = [
			turn("ada", "asked", { error: "[needs_auth] Sign in again." }),
			turn("rex", "asked", { error: "[tab_closed] Waiting to reopen the conversation." }),
		];
		const unknown = turn("rex", "failed", { delivered: true, error: "Its turn was interrupted." });
		await draw(
			<BotRoom room={room({ messages: [post(1, "owner", "go", [unknown]), post(2, "owner", "again", turns)] })} />,
		);
		expect($('[data-bot-room-live="ada"]')?.textContent).toContain("Sign in");
		expect($('[data-bot-room-live="rex"]')?.textContent).toContain("Message saved");
		expect($("[data-bot-room]")?.textContent).not.toMatch(/needs_auth|tab_closed|Retry/);
	});

	it("leaves nothing listening after many rooms were opened and closed", async () => {
		for (let round = 0; round < 25; round++) {
			await draw(<BotRoom key={round} room={room({ id: `r${round}` })} />);
			expect(listeners.size).toBe(1);
		}
		await draw(null);
		expect(listeners.size).toBe(0);
		expect(watchRoom.mock.calls.at(-1)).toEqual([null]);
		expect(useRoomLive.getState()).toEqual({ room: null, live: {} });
	});
});

describe("a room's box", () => {
	it("leaves the live draft to the browser and switches to the long draft face past 8000 characters", async () => {
		await draw(<BotRoom room={room()} />);
		const field = box() as HTMLTextAreaElement;
		await type("글".repeat(8000));
		expect(field.hasAttribute("data-long")).toBe(false);
		await type("글".repeat(8001));
		expect(field.hasAttribute("data-long")).toBe(true);
		expect(field.defaultValue).toBe("");
		expect(field.value).toBe("글".repeat(8001));
		await type("");
		expect(field.hasAttribute("data-long")).toBe(false);
	});

	it("picks a member with the arrows and Enter or Tab, then posts", async () => {
		await draw(<BotRoom room={room()} />);
		await type("@");
		expect(optionNames()).toEqual(["Ada", "Rex", "Mina", "all"]);
		await key("ArrowDown");
		expect(options()[1].getAttribute("aria-selected")).toBe("true");
		await key("Enter");
		expect(box()?.textContent || Reflect.get(box() as object, "value")).toBe("@Rex ");
		expect(command).not.toHaveBeenCalled();
		await type("@Rex @");
		await key("ArrowUp");
		await key("Tab");
		await type("@Rex @all go");
		expect(options()).toEqual([]);
		await key("Enter", { nativeEvent: { isComposing: true } });
		await key("Enter", { shiftKey: true });
		expect(command).not.toHaveBeenCalled();
		await key("Enter");
		expect(command.mock.calls).toEqual([
			[{ action: "roomPost", id: "r1", text: "@Rex @all go", messageId: expect.any(String) }],
		]);
		expect(Reflect.get(box() as object, "value")).toBe("");
	});

	it.each(["수스튜디오", "수뮤직"])("keeps %s distinct and posts the picked name", async name => {
		const names = ["Studio".repeat(10), "수스튜디오", "수뮤직"];
		const bots = BOTS.map((member, i) => ({ ...member, name: names[i], specialty: "프로젝트 설명 ".repeat(20) }));
		useBotsStore.setState({ state: { ...answer, bots } });
		await draw(<BotRoom room={room()} />);
		await type("확인 @");
		expect(optionNames()).toEqual([...names, "all"]);
		for (const option of options()) {
			const label = option.querySelector("[data-room-mention-name]");
			expect(label?.classList.contains("wrap-anywhere")).toBe(true);
			expect(label?.classList.contains("truncate")).toBe(false);
			expect(label?.nextElementSibling?.classList.contains("flex-1")).toBe(true);
			expect(label?.nextElementSibling?.classList.contains("truncate")).toBe(true);
		}
		const index = names.indexOf(name);
		for (let i = 0; i < index; i++) await key("ArrowDown");
		expect(box()?.getAttribute("aria-activedescendant")).toBe(options()[index].id);
		await key("Enter");
		expect(command).not.toHaveBeenCalled();
		expect(Reflect.get(box() as object, "value")).toBe(`확인 @${name} `);
		await key("Enter");
		expect(command.mock.calls).toEqual([
			[{ action: "roomPost", id: "r1", text: `확인 @${name}`, messageId: expect.any(String) }],
		]);
	});

	it("keeps Korean composition and mention selection local to the field", async () => {
		await draw(<BotRoom room={room()} />);
		const model = vi.spyOn(await import("./bot-runs"), "useRunsLabel");
		try {
			for (let i = 1; i <= 10; i++) await type("글".repeat(i));
			await type("한글 @Re");
			await key("Enter", { nativeEvent: { isComposing: true } });
			expect(options()).toHaveLength(1);
			expect(command).not.toHaveBeenCalled();
			await key("Enter");
			expect(Reflect.get(box() as object, "value")).toBe("한글 @Rex ");
			expect(model).not.toHaveBeenCalled();
		} finally {
			model.mockRestore();
			await type("");
		}
	});

	it("closes the list on Escape and gives refused words back", async () => {
		await draw(<BotRoom room={room()} />);
		await type("@a");
		expect(options()).toHaveLength(2);
		await key("Escape");
		expect(options()).toEqual([]);
		command.mockRejectedValueOnce(new Error("offline"));
		await key("Enter");
		expect(Reflect.get(box() as object, "value")).toBe("@a");
		await type("");
	});
});

describe("a room's one action button (#1049)", () => {
	const actions = () => $$(".omp-composer-actions button");
	const asked = () => room({ messages: [post(1, "owner", "go", [turn("ada", "asked")])] });

	it("is Send at rest, Stop while a member answers, and Send again once something is typed", async () => {
		await draw(<BotRoom room={room()} />);
		expect(actions().map(entry => entry.getAttribute("aria-label"))).toEqual(["Send"]);
		expect(actions()[0].hasAttribute("disabled")).toBe(true);
		await draw(<BotRoom room={asked()} />);
		const [stop] = actions();
		expect(actions()).toHaveLength(1);
		expect(stop.getAttribute("aria-label")).toBe("Stop all");
		await type("and the notes");
		// The same button, so nothing beside it moves.
		expect(actions()).toHaveLength(1);
		expect(actions()[0] === stop).toBe(true);
		expect(stop.getAttribute("aria-label")).toBe("Send");
		await click(stop);
		expect(command.mock.calls.map(([request]) => request)).toEqual([
			{ action: "roomPost", id: "r1", text: "and the notes", messageId: expect.any(String) },
		]);
	});

	it("stops from its menu over a draft, which stays, and Enter on an empty box stops nobody", async () => {
		await draw(<BotRoom room={asked()} />);
		await key("Enter");
		expect(command).not.toHaveBeenCalled();
		await type("later");
		const [send] = actions();
		expect(send.querySelector("[data-send-stop-hint]")).not.toBeNull();
		const press = { preventDefault() {}, stopPropagation() {}, clientX: 5, clientY: 5, currentTarget: send };
		await act(async () => handlers(send).onContextMenu(press));
		await click($('[role="menuitem"]'));
		expect(command.mock.calls.map(([request]) => request)).toEqual([
			{ action: "roomStop", id: "r1", bot: undefined },
		]);
		expect(Reflect.get(box() as object, "value")).toBe("later");
		await type("");
	});
});

const item = (n: number, of: string, status: Item["status"]): Item => ({
	id: `i${n}`,
	bot: of,
	number: n,
	session: `/s/${of}-home.jsonl`,
	title: `Task ${n}`,
	status,
	links: [],
	events: [],
	createdAt: AT,
	updatedAt: AT,
	version: 1,
});

describe("a room's item questions", () => {
	const ask = (n: number, bot: string, text: string): Item => ({
		...item(n, bot, "needs_you"),
		question: { id: 11, text, options: ["Yes", "No"] },
	});
	it("shows the leader's inbox question without a room post and drops it when answered elsewhere", async () => {
		const owner = ask(1, "ada", "Publish today?");
		const others = [
			ask(2, "zoe", "Not a member"),
			item(3, "rex", "needs_you"),
			{ ...ask(4, "mina", "Snoozed"), snoozedUntil: "2999-01-01T00:00:00Z" },
		];
		const state = { ...answer, items: [owner, ...others] };
		const update = (row: Item) =>
			act(async () => {
				// A feed delta replaces a single slot in the existing list.
				state.items[0] = row;
				useBotsStore.setState({ state });
			});
		await draw(<BotRoom room={room()} />);
		await update(owner);
		expect($("[data-bot-questions]")?.getAttribute("data-bot-questions")).toBe("1");
		expect($("[data-bot-questions-bar]")?.textContent).toContain("Publish today?");
		await click($("[data-bot-questions-bar]"));
		await flush();
		expect($("[data-bot-question-card]")?.textContent).toContain("Ada");
		expect($("[data-question-text]")?.textContent).toBe("Publish today?");
		await update(item(1, "ada", "working"));
		expect($("[data-bot-questions]")).toBeNull();
		// An answer in another view closes this card. A later question starts folded.
		await update({ ...owner, question: { id: 12, text: "What time?", options: [] } });
		expect($("[data-bot-questions-bar]")?.textContent).toContain("What time?");
		expect($("[data-bot-question-card]")).toBeNull();
		expect(command).not.toHaveBeenCalled();
	});

	it("keeps equal item and question ids on different computers separate in a paired group", async () => {
		const peer = { ...bot("rex", "Remote Rex"), device: "mini" };
		const group = room({
			device: "mini",
			replyMode: "all",
			members: ["ada", "rex"],
			roster: [
				{ id: "ada", name: "Ada" },
				{ id: "rex", name: peer.name, device: peer.device },
			],
		});
		const here = ask(1, "ada", "Here?");
		const there = { ...ask(1, "rex", "There?"), device: peer.device };
		const update = (row: Item) =>
			act(async () =>
				useBotsStore.setState({
					state: {
						bots: [...BOTS, peer],
						rooms: [group],
						remote: [{ device: peer.device, name: "Mini", online: true, bots: [], items: [] }],
						items: [here, ask(2, "rex", "Wrong computer"), row],
					},
				}),
			);
		await update(there);
		await draw(<BotRoom room={group} />);
		await click($("[data-bot-questions-bar]"));
		await flush();
		expect($("[data-bot-question-pager]")?.textContent).toBe("1 / 2");
		await click($("[data-bot-question-next]"));
		expect($("[data-bot-question-item]")?.textContent).toContain("Remote Rex");
		expect($("[data-question-text]")?.textContent).toBe("There?");
		expect($("[data-bot-question-pager]")?.textContent).toBe("2 / 2");
		await click($("[data-bot-question-reply]"));
		await update({ ...there, question: { id: 12, text: "Changed?", options: ["Yes", "No"] } });
		expect($("[data-bot-question-write]")).toBeNull();
		await click($("[data-bot-question-card] [data-choice]"));
		expect(itemChange).toHaveBeenCalledWith(
			"mini",
			expect.objectContaining({
				id: "i1",
				answer: { question: 12, text: "Yes" },
			}),
		);
		expect($("[data-question-text]")?.textContent).toBe("Here?");
		// The acknowledgement may beat the host's feed.
		expect($("[data-bot-question-pager]")).toBeNull();
		await update({ ...there, status: "working", question: undefined });
		expect(Object.values(useItemsUi.getState().pending).flat()).toEqual([]);
		expect($("[data-question-text]")?.textContent).toBe("Here?");
	});
});

describe("a room's work rail (#1049)", () => {
	const show = async (items: Item[]) => {
		await act(async () => useBotsStore.setState({ state: { ...answer, items } }));
		await draw(<BotRoom room={room()} />);
	};
	const rail = () => $("[data-bot-room-box] [data-work-rail-line]");
	const facts = () => $$("[data-rail-part]").map(part => [part.getAttribute("data-rail-part"), part.textContent]);
	const WORK = [
		item(1, "ada", "working"),
		item(2, "rex", "working"),
		item(3, "mina", "needs_you"),
		item(4, "mina", "planned"),
		// Of a bot that is not in the group.
		item(5, "zoe", "working"),
	];

	beforeEach(() => useUiStore.setState({ panelVisible: false }));

	it("opens the phone sheet for a member working outside the room with no item", async () => {
		const width = vi
			.spyOn(HTMLElement.prototype as unknown as Element, "getBoundingClientRect")
			.mockReturnValue({ width: 366, height: 36, top: 0, left: 0, right: 366, bottom: 36 } as DOMRect);
		try {
			await show([]);
			expect(rail()).toBeNull();
			await act(async () =>
				useHostedSessionsStore.setState({
					summaries: { "": { version: "1", sessions: [{ ...summary("/s/ada-home.jsonl"), settling: true }] } },
				}),
			);
			expect(facts()).toEqual([["running", "1"]]);
			await import("./RoomRailSheet");
			await click($("[data-rail-open-sheet]"));
			await flush();
			const sheet = $('[data-sheet-kind="work-rail"]');
			expect(sheet?.textContent).toContain("Ada");
			expect(sheet?.textContent).toContain("Working");
			expect(sheet?.textContent).not.toContain("Ada · Offline");
			expect(sheet?.textContent).not.toContain("No items yet");
		} finally {
			width.mockRestore();
		}
	});

	it("leaves questions to their own bar and counts only the other requests for a reply", async () => {
		const question = { ...item(1, "ada", "needs_you"), question: { id: 1, text: "When?", options: [] } };
		await show([question]);
		expect($("[data-bot-questions-bar]")).not.toBeNull();
		expect(rail()).toBeNull();
		await show([{ ...question, status: "working" }]);
		expect(facts()).toEqual([["running", "1"]]);
		await show([question, item(2, "rex", "needs_you")]);
		expect(facts()).toEqual([
			["needs", "1"],
			["reply", "Reply"],
		]);
	});

	it("adds its members' work up over the field, and is not there while none has any", async () => {
		await show([item(4, "mina", "planned"), item(6, "ada", "done")]);
		expect(rail()).toBeNull();
		await show(WORK);
		expect(facts()).toEqual([
			["running", "2"],
			["needs", "1"],
			["reply", "Reply"],
			["waiting", "1"],
		]);
		// A part opens the side panel, which lists the same: beside it the rail steps aside.
		await click($('[data-rail-part="running"]'));
		expect(useUiStore.getState()).toMatchObject({ panelVisible: true, panelTab: "room-items" });
		expect(rail()).toBeNull();
	});

	it("is one line on a phone that opens every member's items in a sheet", async () => {
		const width = vi
			.spyOn(HTMLElement.prototype as unknown as Element, "getBoundingClientRect")
			.mockReturnValue({ width: 366, height: 36, top: 0, left: 0, right: 366, bottom: 36 } as DOMRect);
		try {
			await show(WORK);
			expect(facts().map(([name]) => name)).toEqual(["running", "needs", "waiting"]);
			expect($$("[data-work-rail-line] button")).toHaveLength(1);
			const line = $("[data-rail-open-sheet]");
			expect(line?.getAttribute("data-state")).toBe("waiting");
			await import("./RoomRailSheet");
			await click(line);
			await flush();
			const sheet = $('[data-sheet-kind="work-rail"]');
			expect(sheet?.textContent).toContain("Crew");
			const rows = [...(sheet?.querySelectorAll("[data-inspector-items] [data-inspector-item-name]") ?? [])];
			expect(rows.map(row => row.firstElementChild?.textContent).sort()).toEqual(["#1", "#2", "#3", "#4"]);
		} finally {
			width.mockRestore();
		}
	});
});

describe("a room's files", () => {
	const named = (name: string) => new File([new Uint8Array(4)], name, { lastModified: 1 });
	const drafted = () => $$("[data-bot-room-draft-files] [data-strip-item]").map(entry => entry.textContent);
	const paste = (files: File[], text = "") =>
		act(async () => {
			handlers(box()).onPaste({
				clipboardData: { files, getData: () => text },
				currentTarget: { selectionStart: 0, selectionEnd: 0 },
				preventDefault: vi.fn(),
			});
			await flush();
		});

	it("go with a post however they were attached, and alone make one", async () => {
		await draw(<BotRoom room={room()} />);
		expect(button("Send")?.hasAttribute("disabled")).toBe(true);
		// The names a file manager copies along are the files themselves.
		await paste([named("notes.pdf")], "/home/me/notes.pdf");
		const input = $('[data-bot-room-box] input[type="file"]');
		await act(async () => {
			handlers(input).onChange({ target: { files: [named("part.glb"), named("gone.zip")], value: "x" } });
			await flush();
		});
		expect(drafted()).toEqual(["notes.pdf", "part.glb", "gone.zip"]);
		await click(button("Remove gone.zip"));
		expect(drafted()).toEqual(["notes.pdf", "part.glb"]);
		await click(button("Send"));
		await flush();
		expect(command.mock.calls).toEqual([
			[
				{
					action: "roomPost",
					id: "r1",
					text: "",
					messageId: expect.any(String),
					attachments: [{ path: "/up/notes.pdf" }, { path: "/up/part.glb" }],
				},
			],
		]);
		expect(drafted()).toEqual([]);
	});

	it("keeps the caption, edited tags and picture order across a room switch", async () => {
		const picture = (name: string) => new File(["chart"], name, { type: "image/png" });
		const show = (id: string) => draw(<BotRoom key={id} room={room({ id })} />);
		await show("charts");
		await paste([picture("a.png"), picture("b.png")], "Compare");
		expect(Reflect.get(box() as object, "value")).toBe("Compare [Image #1] [Image #2] ");
		await type("Only [Image #2]");
		await show("other");
		expect(drafted()).toEqual([]);
		await show("charts");
		expect(Reflect.get(box() as object, "value")).toBe("Only [Image #2]");
		expect(drafted()).toEqual(["#1", "#2"]);
		await click(button("Remove a.png"));
		expect(Reflect.get(box() as object, "value")).toBe("Only [Image #1]");
		await click(button("Send"));
		expect(command.mock.lastCall?.[0]).toMatchObject({
			text: "Only [Image #1]",
			attachments: [{ path: "/up/b.png" }],
		});
	});

	it("come with the caption a paste holds beside them", async () => {
		await draw(<BotRoom room={room()} />);
		await paste([named("chart.csv")], "Sales by week");
		expect(Reflect.get(box() as object, "value")).toBe("Sales by week");
		expect(drafted()).toEqual(["chart.csv"]);
		await click(button("Remove chart.csv"));
		await type("");
	});

	const drag = (kind: string, files: File[], folder?: File) =>
		act(async () => {
			const event = new Event(kind, { bubbles: true, cancelable: true });
			Reflect.set(event, "dataTransfer", {
				types: ["Files"],
				files,
				items: files.map(file => ({ webkitGetAsEntry: () => ({ isDirectory: file === folder }) })),
			});
			$("[data-bot-room-messages]")?.dispatchEvent(event as never);
			await flush();
		});
	it("revokes consent after a rename or roster change and posts only freshly confirmed selections", async () => {
		await import("../../attachments/FolderTransfer");
		const { createOmpApi } = await import("../../../../shared/omp-api");
		const bots = Reflect.get(window, "omp").bots;
		const calls: { action: string; id?: string; request?: { target: { messageId: string } } }[] = [];
		let revision = 0;
		const api = createOmpApi({
			send: vi.fn(),
			on: () => () => {},
			invoke: async <T,>(channel: string, ...args: unknown[]) => {
				expect(channel).toBe("bots:command");
				const call = args[0] as (typeof calls)[number];
				calls.push(call);
				switch (call.action) {
					case "folderPick":
						return { selectionId: "pick", name: "src", path: "/local/src" } as T;
					case "folderScan":
						return {
							ok: true,
							id: String(++revision),
							kind: "remote",
							excluded: ["src/.env", "src/.secret"].map(source => ({ source, reason: "secret" })),
							problems: [],
							totals: { entries: 1, bytes: 8 },
						} as T;
					case "folderStatus":
						return {
							phase: "complete",
							kind: "remote",
							selectionId: call.id,
							omitted: { secrets: 1, links: 0, regenerable: 0 },
						} as T;
					case "roomPost":
						if (revision === 3) throw new Error("expired");
						return answer as T;
					default:
						return { ok: true } as T;
				}
			},
		});
		const original = bots.command;
		Object.assign(bots, { folders: api.bots.folders, command: api.bots.command });
		const check = async (index: number) => {
			const box = $$("input[type=checkbox]")[index];
			Reflect.set(box, "checked", true);
			await click(box);
		};
		try {
			const group = room({ id: "review" });
			await draw(<BotRoom room={group} />);
			await type("  Check  ");
			const folder = named("src");
			await drag("drop", [folder], folder);
			await check(1);
			await click(button("Review sensitive files"));
			const renamed = { ...group, name: "Other" };
			await draw(<BotRoom room={renamed} />);
			expect(document.body.textContent).toContain("The recipient changed");
			expect(calls).toContainEqual({ action: "folderCancel", id: "1" });
			expect(calls.some(c => c.action === "folderStart")).toBe(false);
			await click(button("Review changes"));
			await click(button("Attach"));
			expect(calls).not.toContainEqual({ action: "folderCancel", id: "2" });
			await draw(<BotRoom room={{ ...renamed, members: ["ada"] }} />);
			expect(calls).toContainEqual({ action: "folderCancel", id: "2" });
			await key("Enter");
			expect(calls.some(c => c.action === "roomPost")).toBe(false);
			await click(button("Review changes"));
			await check(1);
			await click(button("Review sensitive files"));
			await check(0);
			await click(button("Attach"));
			const target = calls.filter(c => c.action === "folderScan").at(-1)?.request?.target;
			expect(target).toEqual({ roomId: "review", messageId: expect.any(String), text: "Check", device: null });
			expect(calls).toContainEqual({
				action: "folderStart",
				request: { id: "3", target, secrets: ["src/.secret"] },
			});
			await key("Enter");
			await flush();
			expect(calls.filter(c => c.action === "roomPost")).toEqual([
				{
					action: "roomPost",
					id: "review",
					messageId: target?.messageId,
					text: "Check",
					folders: [{ selectionId: "3" }],
				},
			]);
			expect(calls).not.toContainEqual({ action: "folderCancel", id: "3" });
			expect(drafted()).toEqual(["src"]);
			await click(button("Review changes"));
			expect(calls).toContainEqual({ action: "folderCancel", id: "3" });
			expect(calls.filter(c => c.action === "folderScan").at(-1)?.request?.target.messageId).not.toBe(
				target?.messageId,
			);
			await click(button("Attach"));
			expect(calls.filter(c => c.action === "folderStart").at(-1)).toMatchObject({
				request: { id: "4", secrets: [] },
			});
			await key("Enter");
			await flush();
			expect(calls.filter(c => c.action === "roomPost").at(-1)).toMatchObject({
				id: "review",
				text: "Check",
				folders: [{ selectionId: "4" }],
			});
			expect(calls).toContainEqual({ action: "folderCancel", id: "4" });
			expect(drafted()).toEqual([]);
		} finally {
			bots.command = original;
			Reflect.deleteProperty(bots, "folders");
		}
	});
	it("holds a mixed group draft through refusal, retries a room-bound folder and restores a failed post", async () => {
		await import("../../attachments/FolderTransfer");
		const bots = Reflect.get(window, "omp").bots;
		const pick = vi.fn(async () => ({ selectionId: "pick", name: "src", path: "/local/src" }));
		const scan = vi
			.fn()
			.mockResolvedValueOnce({ ok: false, error: { reason: "updateRequired" } })
			.mockResolvedValue({
				ok: true,
				id: "scan",
				kind: "local",
				excluded: [],
				problems: [],
				totals: { entries: 0, bytes: 0 },
			});
		const start = vi.fn(async () => ({ ok: true }));
		const status = async () => ({
			phase: "complete",
			kind: "local",
			selectionId: "scan",
			omitted: { links: 0, regenerable: 0, secrets: 0 },
		});
		const list = vi.fn(async () => ({ ok: true, items: [] }));
		Reflect.set(bots, "folders", { pick, list, scan, start, status, cancel: async () => ({ ok: true }) });
		try {
			await draw(<BotRoom room={room()} />);
			await type("Check both");
			const folder = named("src");
			await drag("drop", [folder, named("a.csv")], folder);
			await key("Enter");
			expect(command).not.toHaveBeenCalled();
			expect(pick).toHaveBeenCalledWith("src");
			expect(drafted()).toEqual(["a.csv"]);
			expect(document.body.textContent).toContain("Update Momo");
			await click(button("Retry"));
			const target = { roomId: "r1", device: null, messageId: expect.any(String), text: "Check both" };
			expect(scan).toHaveBeenLastCalledWith({
				selectionId: "pick",
				includeDirs: [],
				target,
				previousPaths: [],
			});
			await click(button("Attach"));
			expect(start).toHaveBeenCalledWith({ id: "scan", target, secrets: [] });
			expect(start.mock.calls[0]).toEqual([{ id: "scan", target: scan.mock.calls[1][0].target, secrets: [] }]);
			expect(drafted()).toEqual(["a.csv", "src"]);
			expect(
				$('[data-room-draft-file="ready"] [data-strip-stop][data-strip-remove]')?.getAttribute("aria-label"),
			).toBe("Remove src");
			command.mockRejectedValueOnce(new Error("offline"));
			await click(button("Send"));
			await flush();
			expect(drafted()).toEqual(["a.csv", "src"]);
			await click(button("Send"));
			await flush();
			const sent = command.mock.calls.map(([request]) => request);
			expect(sent).toHaveLength(2);
			expect(sent[0]).toMatchObject({
				action: "roomPost",
				id: "r1",
				text: "Check both",
				messageId: scan.mock.calls[1][0].target.messageId,
				attachments: [{ path: "/up/a.csv" }],
				folders: [{ selectionId: "scan" }],
			});
			expect(sent[1]).toEqual(sent[0]);
			expect(drafted()).toEqual([]);
			await click(button("Folders and received files"));
			await click($$('[role="menuitem"]').find(item => item.textContent?.includes("Received files")));
			expect(list).toHaveBeenCalledOnce();
			expect(document.body.textContent).toContain("No received files");
		} finally {
			Reflect.deleteProperty(bots, "folders");
		}
	});

	it("cancels a changed group target and accepts only a fresh receipt issued for the new preview", async () => {
		await import("../../attachments/FolderTransfer");
		const bots = Reflect.get(window, "omp").bots;
		let revision = 0;
		const pick = vi.fn(async () => ({ selectionId: "pick", name: "src", path: "/local/src" }));
		const scan = vi.fn(async (_request: unknown) => ({
			ok: true,
			id: String(++revision),
			kind: "local",
			excluded: [],
			problems: [],
			totals: { entries: 0, bytes: 0 },
		}));
		const start = vi.fn(async () => ({ ok: true }));
		const cancel = vi.fn(async () => ({ ok: true }));
		const status = vi
			.fn()
			.mockResolvedValueOnce({ phase: "complete", kind: "local", path: "/unverified" })
			.mockResolvedValueOnce({ phase: "complete", kind: "local", selectionId: "1" })
			.mockResolvedValueOnce({
				phase: "complete",
				kind: "local",
				selectionId: "4",
				omitted: { links: 0, secrets: 0, regenerable: 0 },
			});
		Reflect.set(bots, "folders", { pick, scan, start, cancel, status });
		try {
			await draw(<BotRoom room={room()} />);
			await type("First");
			const folder = named("src");
			await drag("drop", [folder], folder);
			await type("Changed");
			expect(cancel).toHaveBeenCalledWith("pick");
			expect(document.body.textContent).toContain("The message changed");
			await key("Enter");
			expect(command).not.toHaveBeenCalled();
			await click(button("Review changes"));
			expect(scan.mock.calls[1][0]).toMatchObject({ target: { text: "Changed" } });
			for (const _of of ["path", "wrong receipt"]) {
				await click(button("Attach"));
				expect(document.body.textContent).toContain("couldn’t be verified");
				expect(drafted()).toEqual([]);
				await click(button("Retry"));
			}
			await click(button("Attach"));
			await key("Enter");
			await flush();
			expect(command.mock.calls[0][0]).toMatchObject({ text: "Changed", folders: [{ selectionId: "4" }] });
			expect(command.mock.calls[0][0]).not.toHaveProperty("attachments");
		} finally {
			Reflect.deleteProperty(bots, "folders");
		}
	});

	it.each(["directory entry", "missing entry", "relative path"])(
		"rejects the entire web folder drop (%s) and holds the caption until the warning is closed",
		async kind => {
			const web = await import("../../../web/runtime");
			const runtime = vi.spyOn(web, "webRuntime");
			vi.mocked(web.webRuntime, { partial: true }).mockReturnValue({ onConnectionState: () => () => {} });
			const api = Reflect.get(window, "omp");
			const upload = vi.spyOn(api.fs, "uploadToHost");
			const pick = vi.fn();
			Reflect.set(api.bots, "folders", { pick });
			try {
				await draw(<BotRoom room={room()} />);
				await type("Check both");
				expect(button("Folders and received files")).toBeUndefined();
				await act(async () => {
					const event = new Event("drop", { bubbles: true, cancelable: true });
					const folder = kind === "missing entry" ? new File([], "자료") : named("사진.png");
					if (kind === "relative path") Reflect.set(folder, "webkitRelativePath", "자료/사진.png");
					Reflect.set(event, "dataTransfer", {
						types: ["text/plain", "Files"],
						files: [named("report.pdf"), folder],
						items: [
							{ kind: "string" },
							{ kind: "file", webkitGetAsEntry: () => ({ isDirectory: false }) },
							{
								kind: "file",
								webkitGetAsEntry: () => (kind === "directory entry" ? { isDirectory: true } : null),
							},
						],
					});
					$("[data-bot-room-messages]")?.dispatchEvent(event as never);
				});
				await key("Enter");
				expect(pick).not.toHaveBeenCalled();
				expect(upload).not.toHaveBeenCalled();
				expect(command).not.toHaveBeenCalled();
				expect(drafted()).toEqual([]);
				expect(document.body.textContent).toContain("Dropped items weren’t attached");
				await click($("[data-bot-room-box] [data-inline-notice] button"));
				await drag("drop", [named("report.pdf")]);
				expect(upload).toHaveBeenCalledOnce();
				expect(drafted()).toEqual(["report.pdf"]);
				await key("Enter");
				await flush();
				expect(command).toHaveBeenCalledWith(expect.objectContaining({ text: "Check both" }));
			} finally {
				Reflect.deleteProperty(api.bots, "folders");
				upload.mockRestore();
				runtime.mockRestore();
			}
		},
	);

	it("takes a drop anywhere on the room without a native folder bridge", async () => {
		await draw(<BotRoom room={room()} />);
		await drag("dragenter", []);
		expect($(".omp-composer-drop")).not.toBeNull();
		const folder = named("src");
		await drag("drop", [folder, named("a.csv")], folder);
		expect($("[data-bot-room-box] [data-drag-active]")).toBeNull();
		expect(drafted()).toEqual(["a.csv"]);
		await click(button("Remove a.csv"));
	});

	it("show as a prompt's do, read from the groups' files whatever tab is open", async () => {
		const attachments = [
			{ name: "notes.txt", path: "r1/u1/notes.txt", mimeType: "text/plain", size: 9 },
			{ name: "run.log", path: "r1/u2/run.log", mimeType: "text/plain", size: 9 },
		];
		await draw(<BotRoom room={room({ messages: [{ ...post(1, "owner", ""), attachments }] })} />);
		await flush();
		const cards = $$("[data-bot-room-files] [data-file-card]");
		expect(cards.map(card => [card.getAttribute("aria-label"), card.getAttribute("data-state")])).toEqual([
			["notes.txt", "ready"],
			["run.log", "ready"],
		]);
		// Words there are none of leave no empty line.
		expect($('[data-bot-room-author="owner"] .markdown-body')).toBeNull();
	});
});

const surface = (components: unknown[], surfaceId = "report") => ({
	version: "1.0",
	createSurface: { surfaceId, components },
});

describe("a bot's inline cards", () => {
	const order = () =>
		$$(".omp-room-text p:not([data-a2ui-surface] p), [data-a2ui-surface]").map(node => node.textContent);
	const label = (text: string) => ({ id: "root", component: "Text", text });
	const first = surface([label("First")], "one");
	const second = surface([label("Second")], "two");

	it("draws the text and cards in the order written, including UTF-16 offsets and a separate hand-off", async () => {
		const message = {
			...post(1, "ada", "한🍑\n\n중간\n\n끝"),
			uiMessages: [first, second],
			uiOffsets: [3, 7],
		};
		const task = post(2, "ada", "@Rex check\nline two\nline three", [turn("rex", "replied")]);
		await draw(<BotRoom room={room({ messages: [message, task] })} />);
		await flush();
		expect(order().slice(0, 5)).toEqual(["한🍑", "First", "중간", "Second", "끝"]);
		expect($$("[data-a2ui-surface]")).toHaveLength(2);
		expect($('[data-bot-room-post="1"] [data-folded]')).toBeNull();
		expect($('[data-bot-room-post="2"] [data-folded]')).not.toBeNull();
	});

	it("moves a surface to its last update, keeps all its data, and removes deleted surfaces only", async () => {
		const message = {
			...post(1, "ada", "A\n\nB\n\nC"),
			uiMessages: [
				first,
				second,
				{
					version: "1.0",
					updateComponents: { surfaceId: "one", components: [{ ...label(""), text: { "@path": "/value" } }] },
				},
				{ version: "1.0", updateDataModel: { surfaceId: "one", value: { value: "Updated" } } },
			],
			uiOffsets: [0, 1, 4, 4],
		};
		await draw(<BotRoom room={room({ messages: [message] })} />);
		expect(order()).toEqual(["A", "Second", "B", "Updated", "C"]);
		const deleted = {
			...message,
			uiMessages: [...message.uiMessages, { version: "1.0", deleteSurface: { surfaceId: "two" } }],
			uiOffsets: [...message.uiOffsets, 7],
		};
		await draw(<BotRoom room={room({ messages: [deleted] })} />);
		expect(order()).toEqual(["A", "B", "Updated", "C"]);
	});

	it("keeps the old text then cards fallback for absent or inconsistent positions", async () => {
		for (const uiOffsets of [undefined, [1], [3, 1], [1, 10], [2, 3]]) {
			const message = { ...post(1, "ada", "A🍑B"), uiMessages: [first, second], uiOffsets };
			await draw(<BotRoom room={room({ messages: [message] })} />);
			expect(order()).toEqual(["A🍑B", "First", "Second"]);
		}
	});

	it("replays a card-only post and its updates once, independently of the next post and its hand-off", async () => {
		const report = {
			...post(1, "ada", ""),
			uiMessages: [
				surface([{ id: "root", component: "Text", text: "removed" }], "old"),
				{ version: "1.0", deleteSurface: { surfaceId: "old" } },
				{ version: "1.0", createSurface: { surfaceId: "report" } },
				{
					version: "1.0",
					updateComponents: {
						surfaceId: "report",
						components: [
							{
								id: "root",
								component: "Table",
								columns: [{ key: "owner", label: "Owner" }],
								rows: { "@path": "/rows" },
							},
						],
					},
				},
				{ version: "1.0", updateDataModel: { surfaceId: "report", value: { rows: [{ owner: "Ada" }] } } },
			],
		};
		const made = room({ messages: [report], lastSeq: 1 });
		expect(roomPreview(made, BOTS, translate)).toBe("Ada: Shared a card");
		await draw(<BotRoom room={made} />);
		await flush();
		expect($('[data-bot-room-post="1"] .omp-room-text')).toBeNull();
		expect($('[data-a2ui-surface="old"]')).toBeNull();
		expect($("tbody td")?.textContent).toBe("Ada");

		const next = {
			...post(2, "rex", "@Ada check\nline two\nline three", [turn("ada", "replied")]),
			uiMessages: [surface([{ id: "root", component: "Text", text: "Ready" }])],
		};
		const messages = [structuredClone(report), next];
		await draw(<BotRoom room={{ ...made, messages, lastSeq: 2 }} />);
		expect($$('[data-a2ui-surface="report"]')).toHaveLength(1);
		expect($('[data-bot-room-post="1"] tbody td')?.textContent).toBe("Ada");
		expect($('[data-bot-room-post="2"] [data-folded]')).not.toBeNull();
		expect($("[data-bot-room-aside] [data-a2ui-surface]")).toBeNull();
		await click($("[data-bot-room-fold]"));
		expect($("[data-bot-room-aside] [data-a2ui-surface]")?.textContent).toContain("Ready");

		// A final receipt can append data to the same post while the next member's surface has the same id.
		const updated = {
			...report,
			uiMessages: [
				...report.uiMessages,
				{ version: "1.0", updateDataModel: { surfaceId: "report", path: "/rows", value: [{ owner: "Mina" }] } },
			],
		};
		await draw(<BotRoom room={{ ...made, messages: [updated, next], lastSeq: 2 }} />);
		expect($$("tbody td").map(cell => cell.textContent)).toEqual(["Mina"]);
		expect($$('[data-a2ui-surface="report"]')).toHaveLength(2);
		expect($('[data-bot-room-post="2"] [data-a2ui-surface]')?.textContent).toContain("Ready");
	});

	it("uses one toggle per hand-off, even for cards alone, and preserves inline order on updates", async () => {
		const turns = [turn("rex", "replied")];
		const note = { ...post(1, "ada", "ABC", turns), uiMessages: [first, second], uiOffsets: [1, 2] };
		const other = { ...post(2, "ada", "", turns), uiMessages: [first] };
		const show = (message: RoomMessage) => draw(<BotRoom room={room({ messages: [message, other] })} />);
		await show(note);
		expect($$("[data-bot-room-fold]")).toHaveLength(2);
		expect($('[data-bot-room-post="2"] [data-folded]')?.textContent).toBe("Shared a card");
		expect($$("[data-a2ui-surface]")).toHaveLength(0);
		await click($("[data-bot-room-fold]"));
		expect(order().slice(0, 5)).toEqual(["A", "First", "B", "Second", "C"]);
		await show({ ...note, text: "ABCD", uiOffsets: [1, 3] });
		expect(order().slice(0, 5)).toEqual(["A", "First", "BC", "Second", "D"]);
		await click($("[data-bot-room-fold]"));
		expect($$("[data-a2ui-surface]")).toHaveLength(0);
		await click($('[data-bot-room-post="2"] [data-bot-room-fold]'));
		expect($$("[data-a2ui-surface]").map(card => card.textContent)).toEqual(["First"]);
	});

	it("shows a saved button as unavailable and never answers a session from the transcript", async () => {
		const uiMessages = [
			surface([
				{ id: "root", component: "Button", child: "label", action: { event: { name: "send" } } },
				{ id: "label", component: "Text", text: "Send report" },
			]),
		];
		await draw(<BotRoom room={room({ messages: [{ ...post(1, "ada", "OK"), uiMessages, uiOffsets: [0] }] })} />);
		const action = $("[data-a2ui-action]");
		expect(action?.getAttribute("aria-disabled")).toBe("true");
		await click(action);
		expect(respondExtensionUi).not.toHaveBeenCalled();
		expect(command).not.toHaveBeenCalled();
	});
});

describe("the files a bot writes of", () => {
	const SHOT = "data:image/png;base64,iVBORw0KGgo=";
	const { fs, system } = window.omp;
	/** What was read: how, of what path and by which tab. */
	let reads: string[][];
	const seen = (method: string, answer: object) => async (path: string, tabId?: string) => {
		reads.push([method, path, tabId ?? "the active tab"]);
		return answer;
	};
	/** By which tab each path was read, however it was. */
	const readBy = () => {
		const tabs = new Map<string, Set<string>>();
		for (const [, path, tab] of reads) tabs.set(path, (tabs.get(path) ?? new Set()).add(tab));
		return Object.fromEntries([...tabs].map(([path, by]) => [path, [...by].join()]));
	};
	beforeEach(() => {
		reads = [];
		const file = { ok: true, size: 9, mtimeMs: 1 };
		const away = { ok: false, code: "remote_path_native", error: "On another device" };
		const files = {
			...fs,
			readImage: seen("readImage", { ...file, dataUrl: SHOT, mime: "image/png" }),
			stat: seen("stat", file),
			filePreview: seen("filePreview", file),
			mediaStream: seen("mediaStream", { ...file, url: "media://1", mime: "video/mp4" }),
			read: async (path: string, _maxBytes: number, tabId?: string) =>
				seen("read", path.endsWith("/") ? { ok: false, code: "not_a_file" } : { ...file, content: "x" })(
					path,
					tabId,
				),
		};
		Object.assign(window.omp, {
			fs: files,
			system: { ...system, openPath: seen("open", away), revealPath: seen("reveal", away) },
		});
	});
	afterEach(() => void Object.assign(window.omp, { fs, system }));

	/** Win is on a paired Windows computer, Ada here. The window shows a tab of a third computer. */
	const win = { ...bot("win", "Win"), device: "peer-win" };
	const mixed = (messages: RoomMessage[], over: Partial<Room> = {}) => {
		const made = room({
			members: ["ada", "win"],
			roster: [
				{ id: "ada", name: "Ada" },
				{ id: "win", name: "Win", device: "peer-win" },
			],
			messages,
			lastSeq: messages.length,
			ownerSeen: messages.length,
			...over,
		});
		answer = { ...answer, bots: [...BOTS, win], rooms: [made] };
		useBotsStore.setState({ state: answer });
		const other = { id: "t9", cwd: "/elsewhere", status: "ready", device: "third" };
		useTabsStore.setState({ tabs: [other], activeTabId: "t9" } as never);
		return made;
	};
	const settle = async () => {
		await flush();
		await flush();
	};
	const pictures = (seq: number) =>
		$$(`[data-bot-room-post="${seq}"] img[src="${SHOT}"]`).map(image => image.getAttribute("alt"));

	it("keeps pictures on both a plain ask and a single decision with matching words in the room", async () => {
		const made = mixed([], { device: "group-host" });
		const text = "Keep this?";
		const options = ["Yes", "No"];
		const own = { name: "first.png", url: `momo-image:${"a".repeat(64)}` };
		const other = { name: "second.png", url: `momo-image:${"b".repeat(64)}` };
		const question = {
			id: 17,
			text,
			options,
			images: [own],
			decisions: [{ question: text, options, images: [other] }],
		};
		const row = { ...item(1, "win", "needs_you"), device: "peer-win", question };
		useBotsStore.setState({ state: { ...answer, items: [row] } });
		await draw(<BotRoom room={made} />);
		await click($("[data-bot-questions-bar]"));
		await act(() => vi.dynamicImportSettled());
		await settle();
		expect($$("[data-bot-question-card] img").map(node => node.getAttribute("alt"))).toEqual([
			"first.png",
			"second.png",
		]);
		expect($("[data-answer-step]")?.textContent).not.toContain(text);
		expect(readBy()).toEqual({ [own.url]: "~bots:peer-win:win", [other.url]: "~bots:peer-win:win" });
	});

	it("defers hand-off pictures and reads uploaded image components from the room only", async () => {
		const uiMessages = [
			surface([{ id: "root", component: "Image", url: "r1/u1/shot.png" }], "shot"),
			surface([{ id: "root", component: "Gallery", images: [{ url: "r1/u1/tile.png" }] }], "album"),
			surface([{ id: "root", component: "ImageCompare", before: "r1/u1/old.png", after: "r1/u1/new.png" }], "pair"),
			surface([{ id: "root", component: "File", path: "C:/cards/deck.pdf" }], "file"),
		];
		const note = {
			...post(1, "win", "@Ada review ![note](notes.png)", [turn("ada", "replied")]),
			uiMessages,
			uiInRoom: true as const,
		};
		const made = mixed([note], { device: "room-host" });
		await draw(<BotRoom room={made} />);
		await settle();
		expect(reads).toEqual([]);
		expect($$("[data-bot-room-fold]")).toHaveLength(1);
		await click($("[data-bot-room-fold]"));
		await act(() => vi.dynamicImportSettled());
		await settle();
		expect($$("[data-a2ui-surface]")).toHaveLength(4);
		expect(readBy()).toEqual({
			"r1/u1/shot.png": "~rooms:room-host",
			"r1/u1/tile.png": "~rooms:room-host",
			"r1/u1/old.png": "~rooms:room-host",
			"r1/u1/new.png": "~rooms:room-host",
			"notes.png": "~bots:peer-win:win",
			"C:/cards/deck.pdf": "~bots:peer-win:win",
		});
		await click($("[data-bot-room-fold]"));
		expect($("[data-a2ui-surface]")).toBeNull();
		expect(pictures(1)).toEqual([]);
	});

	it("labels both directions of explicit external messages and never resolves their references on a member's host", async () => {
		const notes = (["incoming", "outgoing"] as const).map((direction, index) => ({
			...post(index + 1, "win", "@Ada forwarded\nsee ![copy](notes.png)\nlast line"),
			relay: { direction, peer: "Guest" },
		}));
		const group = mixed(notes);
		await draw(<BotRoom room={group} />);
		await settle();
		expect($$("[data-bot-room-relay]").map(label => label.textContent)).toEqual([
			"External · From Guest",
			"External · To Guest",
		]);
		expect(roomPreview(group, [win], translate)).toContain("Win · External · To Guest");
		expect(roomPreview({ ...group, messages: notes.slice(0, 1) }, [win], translate)).toContain(
			"Win · External · From Guest",
		);
		expect($("[data-bot-room-to], [data-room-mention]")).toBeNull();
		expect($$("[data-bot-room-fold]")).toHaveLength(2);
		await click($("[data-bot-room-fold]"));
		await settle();
		expect(reads).toEqual([]);
	});

	it("are read on the computer each bot is on, though the group holds bots of two", async () => {
		const made = mixed([
			post(1, "win", "![slash](C:/Users/admin/AppData/Local/Temp/shots/shot.png)"),
			post(2, "win", "Look ![back](C:\\Users\\admin\\.momo\\bots\\win\\shot.png) and ![near](shots/near.png)"),
			post(3, "ada", "![here](/Users/me/shot.png)\n![near](shots/near.png)"),
			// What a bot writes to another is folded, its pictures the same.
			post(4, "win", "@Ada ![asked](C:/Users/admin/asked.png)", [turn("ada", "replied")]),
		]);
		await draw(<BotRoom room={made} />);
		await settle();
		expect(pictures(4)).toEqual([]);
		expect(readBy()["C:/Users/admin/asked.png"]).toBeUndefined();
		await click($('[data-bot-room-post="4"] [data-bot-room-fold]'));
		await settle();
		expect(reads.toSorted()).toEqual(
			[
				["readImage", "C:/Users/admin/AppData/Local/Temp/shots/shot.png", "~bots:peer-win:win"],
				["readImage", "C:\\Users\\admin\\.momo\\bots\\win\\shot.png", "~bots:peer-win:win"],
				["readImage", "shots/near.png", "~bots:peer-win:win"],
				["readImage", "/Users/me/shot.png", "~bots::ada"],
				["readImage", "shots/near.png", "~bots::ada"],
				["readImage", "C:/Users/admin/asked.png", "~bots:peer-win:win"],
			].toSorted(),
		);
		expect([1, 2, 3, 4].map(pictures)).toEqual([["slash"], ["back", "near"], ["here", "near"], ["asked"]]);
	});

	it("play, preview and open from that computer, also while it still writes", async () => {
		const text = [
			"![clip](C:/v/clip.mp4) ![deck](C:/v/deck.pptx)",
			"[report](C:\\v\\_out\\report.pdf) and [out](C:/v/out/)",
		].join("\n\n");
		const made = mixed([post(1, "win", text), post(2, "owner", "go", [turn("win", "asked")])]);
		await draw(<BotRoom room={made} />);
		const writes = { bot: "win", tabId: "a", phase: "writing" as const, at: 0, text: "![now](C:/v/now.png) and" };
		await live({ room: "r1", reset: true, live: [writes] });
		await settle();
		const link = (label: string) => $$("[data-bot-room-post] a").find(entry => entry.textContent === label);
		await click(link("report"));
		await settle();
		expect($("[data-dialog-nofocus] h2")?.textContent).toBe("report.pdf");
		// The Files panel shows the folder of the tab in front, which is another computer's.
		expect(button("Open in Files panel")).toBeUndefined();
		await click(link("out"));
		await settle();
		// No Finder here can show a folder there. The toast says so.
		expect(reads).toContainEqual(["reveal", "C:/v/out/", "~bots:peer-win:win"]);
		expect(new Set(Object.values(readBy()))).toEqual(new Set(["~bots:peer-win:win"]));
		expect(Object.keys(readBy())).toEqual(
			expect.arrayContaining(["C:/v/clip.mp4", "C:/v/deck.pptx", "C:/v/_out/report.pdf", "C:/v/now.png"]),
		);
	});

	it("are found in a paired computer's group, and once their bot left it", async () => {
		const messages = [
			post(1, "mina", "![own](a.png)"),
			post(2, "far", "![mini](b.png)"),
			post(3, "win", "![left](c.png)"),
			post(4, "nobody", "![gone](d.png)"),
		];
		const roster = [
			{ id: "mina", name: "Mina" },
			{ id: "far", name: "Far", device: "mini" },
		];
		await draw(<BotRoom room={mixed(messages, { device: "mini", members: ["mina", "far"], roster })} />);
		await settle();
		expect(readBy()).toEqual({
			"a.png": "~bots::mina",
			"b.png": "~bots:mini:far",
			"c.png": "~bots:peer-win:win",
			"d.png": "~bots:mini:nobody",
		});
	});

	const host = (state: string) =>
		act(async () => useRemoteStore.setState({ state: { hosts: [{ deviceId: "peer-win", state }] } } as never));

	it("wait for a computer that is away, and show once it is back", async () => {
		await host("offline");
		await draw(<BotRoom room={mixed([post(1, "win", "![shot](C:/a.png)"), post(2, "ada", "![here](/a.png)")])} />);
		await settle();
		expect(readBy()).toEqual({ "/a.png": "~bots::ada" });
		await host("online");
		await settle();
		expect(readBy()).toEqual({ "/a.png": "~bots::ada", "C:/a.png": "~bots:peer-win:win" });
		expect(pictures(1)).toEqual(["shot"]);
	});

	it("recovers file and media previews requested before the first connection snapshot", async () => {
		const { mediaStream, stat } = window.omp.fs;
		const missing = { ok: false, error: "Not yet connected" } as const;
		Object.assign(window.omp.fs, {
			mediaStream: vi.fn(mediaStream).mockResolvedValueOnce(missing),
			stat: vi.fn(stat).mockResolvedValueOnce({ ...missing, size: 0, mtimeMs: 0 }),
		});
		const made = mixed([
			{
				...post(1, "win", ""),
				uiMessages: [
					surface([
						{ id: "root", component: "Column", children: ["clip", "shot"] },
						{ id: "clip", component: "Media", url: "C:/v/clip.mp4" },
						{ id: "shot", component: "File", path: "C:/v/shot.png" },
					]),
				],
			},
		]);
		await draw(<BotRoom room={made} />);
		await settle();
		expect($("[data-chat-media-unavailable]")).not.toBeNull();
		await host("online");
		await act(() => vi.dynamicImportSettled());
		await settle();
		expect($('[data-chat-media="video"][data-state="ready"]')).not.toBeNull();
		expect($('[data-preview="image"] img')).not.toBeNull();
		expect(readBy()).toEqual({ "C:/v/clip.mp4": "~bots:peer-win:win", "C:/v/shot.png": "~bots:peer-win:win" });
	});

	it("read each inline card on its author's computer, including when the paired bot reconnects", async () => {
		const parts = [
			{ component: "Media", url: "C:/Users/admin/shot.png" },
			{ component: "Media", url: "C:\\Users\\admin\\.momo\\shot.png" },
			{ component: "Media", url: "file:///C:/Users/admin/clip.mp4" },
			{ component: "Image", url: "C:\\Users\\admin\\image.png" },
			{ component: "ImageCompare", before: "C:/v/old.png", after: "C:/v/new.png" },
			{ component: "Gallery", images: [{ url: "C:/v/a.png" }, { url: "C:/v/b.png" }] },
			{ component: "File", path: "C:/Users/admin/deck.pptx" },
		].map((part, index) => ({ id: `p${index}`, ...part }));
		const root = { id: "root", component: "Column", children: parts.map(part => part.id) };
		const made = mixed(
			[
				{ ...post(1, "win", "Before\n\nAfter"), uiMessages: [surface([root, ...parts])], uiOffsets: [6] },
				{ ...post(2, "ada", "OK"), uiMessages: [surface([{ id: "root", component: "Image", url: "here.png" }])] },
			],
			{ device: "group-host" },
		);
		await host("offline");
		await draw(<BotRoom room={made} />);
		await settle();
		expect(readBy()).toEqual({ "here.png": "~bots::ada" });
		await host("online");
		await act(() => vi.dynamicImportSettled());
		await settle();
		const there = "~bots:peer-win:win";
		expect(readBy()).toEqual({
			"here.png": "~bots::ada",
			"C:/Users/admin/shot.png": there,
			"C:\\Users\\admin\\.momo\\shot.png": there,
			"C:/Users/admin/clip.mp4": there,
			"C:\\Users\\admin\\image.png": there,
			"C:/v/old.png": there,
			"C:/v/new.png": there,
			"C:/v/a.png": there,
			"C:/v/b.png": there,
			"C:/Users/admin/deck.pptx": there,
		});
		expect($("[data-a2ui-compare-stage] [role=slider]")).not.toBeNull();
		expect($$("[data-a2ui-gallery] img")).toHaveLength(2);
		expect($$('[data-preview="image"] img')).toHaveLength(2);
		const loaded = reads.length;
		await host("offline");
		await host("online");
		await settle();
		expect(reads.slice(loaded)).toEqual([]);
	});
});

describe("a member's card", () => {
	it("is answered in the room, under the member's name, in its own session", async () => {
		const path = "/s/rex-room.jsonl";
		useTabsStore.setState({ tabs: [{ id: "rex-tab", sessionPath: path, cwd: "/b/rex", title: "" }] } as never);
		const asked = room({ messages: [post(1, "owner", "go", [turn("rex", "asked")])] });
		ensureTabRuntime("rex-tab");
		const question = { id: 5, text: "Item question", options: [] };
		useBotsStore.setState({ state: { ...answer, items: [{ ...item(1, "ada", "needs_you"), question }] } });
		await draw(<BotRoom room={asked} />);
		expect($("[data-bot-questions-bar]")?.textContent).toContain(question.text);
		await act(async () => {
			useHostedSessionsStore.setState({
				summaries: { "": { version: "v", sessions: [summary(path, "input")] } },
			});
			const store = sessionRuntimeStore<ExtensionUiStore>("rex-tab", "extensionUi");
			store?.getState().pushRequest({
				type: "extension_ui_request",
				id: "ask-1",
				method: "ask",
				questions: [
					{ id: "q", question: "Ship it?", options: [{ label: "Yes" }, { label: "No" }], recommended: 0 },
				],
			});
		});
		const card = $('[data-bot-room-ask="rex"]');
		expect($("[data-bot-questions]")).toBeNull();
		expect(card?.textContent).toContain("Rex needs you");
		expect(card?.textContent).toContain("Ship it?");
		expect($('[data-bot-room-live="rex"] [data-bot-room-doing]')?.textContent).toContain("Waiting for you");
		const inCard = (words: RegExp) =>
			$$('[data-bot-room-ask="rex"] button').find(entry => words.test(entry.textContent ?? ""));
		await click(inCard(/Yes/));
		await act(async () => {
			const form = $('[data-bot-room-ask="rex"] form');
			form?.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }) as never);
		});
		await flush();
		expect(respondExtensionUi.mock.calls).toEqual([[expect.objectContaining({ id: "ask-1" }), "rex-tab"]]);
		expect($("[data-bot-questions-bar]")?.textContent).toContain(question.text);
		expect(itemChange).not.toHaveBeenCalled();
	});

	it("opens the member's own chat to answer a pending button, leaving saved room cards inert", async () => {
		const path = "/s/rex-room.jsonl";
		const tabId = "rex-button";
		const { switchTab } = useTabsStore.getState();
		const focus = vi.fn(async () => {});
		useTabsStore.setState({
			tabs: [{ id: tabId, sessionPath: path, cwd: "/b/rex", title: "" }],
			switchTab: focus,
		} as never);
		ensureTabRuntime(tabId);
		const store = sessionRuntimeStore<ExtensionUiStore>(tabId, "extensionUi");
		try {
			await draw(<BotRoom room={room({ messages: [post(1, "owner", "go", [turn("rex", "asked")])] })} />);
			await act(async () => {
				useHostedSessionsStore.setState({
					summaries: { "": { version: "v", sessions: [summary(path, "input")] } },
				});
				store?.getState().pushRequest({
					type: "extension_ui_request",
					id: "button",
					method: "form",
					html: a2uiMarkerForm("room-call"),
				});
			});
			await act(() => vi.dynamicImportSettled());
			expect($('[data-bot-room-ask="rex"]')?.textContent).toContain(translate("bots.groups.cardAnswer"));
			await click($('[data-a2ui-waiting="room-call"] [data-a2ui-jump]'));
			expect(focus).toHaveBeenCalledWith(tabId);
			expect(respondExtensionUi).not.toHaveBeenCalled();
			await click($("[data-a2ui-dock-skip]"));
			expect(respondExtensionUi.mock.calls).toEqual([
				[expect.objectContaining({ id: "button", cancelled: true }), tabId],
			]);
		} finally {
			useTabsStore.setState({ switchTab });
		}
	});
});

describe("members waiting behind the card shown", () => {
	it("are named on one line that is cut, never wider than a phone", async () => {
		const long = { ...BOTS[0], name: "Ada of the very long name ".repeat(6).trim() };
		const paths = ["/s/ada-room.jsonl", "/s/rex-room.jsonl"];
		useBotsStore.setState({ state: { ...answer, bots: [long, ...BOTS.slice(1)] } });
		useTabsStore.setState({
			tabs: paths.map((sessionPath, at) => ({ id: `t${at}`, sessionPath, cwd: "/b", title: "" })),
		} as never);
		for (const id of ["t1", "t0"]) ensureTabRuntime(id);
		await draw(<BotRoom room={room()} />);
		await act(async () => {
			useHostedSessionsStore.setState({
				summaries: {
					"": { version: "v", sessions: paths.map(path => summary(path, "input")) },
				},
			});
			const store = sessionRuntimeStore<ExtensionUiStore>("t1", "extensionUi");
			store?.getState().pushRequest({
				type: "extension_ui_request",
				id: "ask-2",
				method: "ask",
				questions: [{ id: "q", question: "Ship it?", options: [{ label: "Yes" }, { label: "No" }] }],
			} as never);
		});
		expect($("[data-bot-room-ask]")?.getAttribute("data-bot-room-ask")).toBe("rex");
		const waiting = $("[data-bot-room-waiting]");
		expect(waiting?.getAttribute("title")).toBe(long.name);
		expect(waiting?.className).not.toContain("shrink-0");
		expect(waiting?.className).toContain("min-w-0");
		expect(waiting?.querySelector(".truncate")?.textContent).toBe(long.name);
	});
});

describe("a member that asks somewhere else", () => {
	const openTab = useTabsStore.getState().openTab;
	const opened = vi.fn(async (_options?: object) => null as unknown as string);
	beforeEach(() => useTabsStore.setState({ openTab: opened as never }));
	afterEach(() => {
		useTabsStore.setState({ openTab });
		opened.mockClear();
	});
	const asks = (sessions: Record<string, string>) =>
		act(async () =>
			useHostedSessionsStore.setState({
				summaries: Object.fromEntries(
					Object.entries(sessions).map(([device, sessionPath]) => [
						device,
						{ version: "v", sessions: [summary(sessionPath, "approval")] },
					]),
				),
			}),
		);

	it("opens its chat for the room, not its home chat, when another window runs it", async () => {
		await draw(<BotRoom room={room({ messages: [post(1, "owner", "go", [turn("rex", "asked")])] })} />);
		await asks({ "": "/s/rex-room.jsonl" });
		expect(document.body.textContent).toContain("Rex wants your approval");
		await click(button("Open"));
		expect(opened).toHaveBeenCalledTimes(1);
		expect(opened.mock.calls[0]?.[0]).toMatchObject({ sessionPath: "/s/rex-room.jsonl", cwd: "/b/rex" });
	});

	it("opens the latest thread when both the old and new chats await approval elsewhere", async () => {
		const shown = room({ messages: [post(1, "owner", "go", [turn("rex", "asked")])] });
		const next = "/s/rex-next.jsonl";
		const sessions = [summary(shown.threads.rex, "approval"), summary(next, "approval")];
		useHostedSessionsStore.setState({ summaries: { "": { version: "v", sessions } } });
		await draw(<BotRoom room={shown} />);
		expect(document.body.textContent).toContain("Rex wants your approval");
		await draw(<BotRoom room={{ ...shown, threads: { rex: next } }} />);
		await click(button("Open"));
		expect(opened.mock.calls[0]?.[0]).toMatchObject({ sessionPath: next });
	});

	it("reads a paired host's member on its host only", async () => {
		const far = { ...bot("far", "Far"), device: "mini", home: "/s/same.jsonl" };
		useBotsStore.setState({ state: { ...answer, bots: [...BOTS, far] } });
		// A chat of this computer under the same path is another chat.
		useTabsStore.setState({
			tabs: [{ id: "here", sessionPath: "/s/same.jsonl", cwd: "/b/x", title: "" }],
		} as never);
		await draw(<BotRoom room={room({ members: ["ada", "far"], threads: { far: "/s/same.jsonl" } })} />);
		await asks({ "": "/s/same.jsonl" });
		expect(document.body.textContent).not.toContain("Far wants");
		await asks({ mini: "/s/same.jsonl" });
		expect(document.body.textContent).toContain("Far wants your approval");
	});

	it("opens a paired member's chat for the room, and its home chat only on a host that asks it there", async () => {
		const far = { ...bot("far", "Far"), device: "mini" };
		const remote = [{ device: "mini", name: "Mini", online: true, bots: [far], items: [] }];
		useBotsStore.setState({ state: { ...answer, bots: [far], remote } as never });
		useRemoteStore.setState({ state: { hosts: [{ deviceId: "mini", name: "Mini", state: "online" }] } } as never);
		const asked = [post(1, "owner", "go", [turn("far", "asked")])];
		await draw(<BotRoom room={room({ members: ["far"], messages: asked, threads: { far: "/s/far-room.jsonl" } })} />);
		// Its home chat asks for something of its own: no word of that in the room.
		await asks({ mini: "/s/far-home.jsonl" });
		expect(document.body.textContent).not.toContain("Far wants");
		await asks({ mini: "/s/far-room.jsonl" });
		await click(button("Open"));
		expect(opened.mock.calls.at(-1)?.[0]).toMatchObject({ sessionPath: "/s/far-room.jsonl", device: "mini" });
		// An older host names no chat: its home chat answers, and is the room's only while a question is with it.
		const legacy = room({ members: ["far"], threads: {} });
		const history = vi.fn(() => asked);
		Object.defineProperty(legacy, "messages", { get: history });
		await draw(<BotRoom room={legacy} />);
		expect(history).toHaveBeenCalled();
		history.mockClear();
		await asks({ mini: "/s/other.jsonl" });
		expect(history).not.toHaveBeenCalled();
		await asks({ mini: "/s/far-home.jsonl" });
		expect(document.body.textContent).toContain("Far wants your approval");
		await draw(<BotRoom room={room({ members: ["far"], threads: {} })} />);
		expect(document.body.textContent).not.toContain("Far wants");
	});
});

describe("a room's members", () => {
	const showMembers = async (shown = room()) => {
		useBotsStore.setState({ state: { ...answer, rooms: [shown] } });
		await act(async () => openPageTab("room", shown.id));
		await draw(<RoomPanel view="room-members" />);
	};

	it("open their home chat or their settings from the side panel", async () => {
		await showMembers();
		const rows = $$("[data-room-member]").map(row => row.getAttribute("data-room-member"));
		expect(rows).toEqual(["ada", "rex", "mina"]);
		await click(button("Rex settings"));
		expect(usePageTabs.getState().tabs.at(-1)).toEqual({
			id: "bot:rex",
			kind: "bot",
			key: "rex",
			view: "settings",
		});
		expect(useUiStore.getState()).toMatchObject({ destination: "tab", pageTab: "bot:rex" });
		const open = vi.spyOn(useTabsStore.getState(), "openTab").mockResolvedValue("t-rex");
		await act(async () => openPageTab("room", "r1"));
		await click($('[data-room-member="rex"] button'));
		expect(open.mock.calls[0][0]).toMatchObject({ botHome: { id: "rex", rotate: false } });
		expect(useUiStore.getState().destination).toBe("session");
	});

	it("show the first one left as leader once the leader is on no computer any more", async () => {
		await showMembers(room({ members: ["gone", "rex", "mina"], replyMode: "bot:gone" }));
		expect(Reflect.get(handlers($("[data-room-mode]")), "value")).toBe("bot:rex");
	});

	it("shows working for Home and settling room threads without claiming a reply", async () => {
		const group = room();
		await showMembers(group);
		const doing = (id: string) => $(`[data-room-member="${id}"] [data-room-member-doing]`)?.textContent;
		await act(async () =>
			useHostedSessionsStore.setState({
				summaries: {
					"": {
						version: "1",
						sessions: [summary("/s/ada-home.jsonl"), { ...summary(group.threads.rex), settling: true }],
					},
				},
			}),
		);
		expect([doing("ada"), doing("rex"), doing("mina")]).toEqual(["Working", "Working", undefined]);
		await act(async () => useHostedSessionsStore.setState({ summaries: {} }));
		expect(doing("ada")).toBeUndefined();
		expect(doing("rex")).toBeUndefined();
	});

	it("say what they do while they answer, beside who answers and Edit group", async () => {
		const group = room({ messages: [post(1, "owner", "go", [turn("rex", "asked")])] });
		await showMembers(group);
		expect($('[data-room-member="rex"] [data-working-arc]')).toBeNull();
		await act(async () =>
			useHostedSessionsStore.setState({
				summaries: { "": { version: "1", sessions: [summary(group.threads.rex)] } },
			}),
		);
		expect($('[data-room-member="rex"]')?.textContent).toContain("Thinking");
		expect($('[data-room-member="ada"]')?.textContent).not.toContain("Thinking");
		await act(async () => handlers($("[data-room-mode]")).onChange({ target: { value: "all" } }));
		expect(command.mock.calls).toEqual([[{ action: "roomUpdate", id: "r1", replyMode: "all" }]]);
		await click(button("Edit group…"));
		expect(useBotDialogs.getState().dialog).toEqual({ kind: "group", room: "r1" });
	});

	it("updates a member's activity in the panel only when the displayed status changes", async () => {
		const shown = room({ messages: [post(1, "owner", "go", [turn("rex", "asked")])] });
		useBotsStore.setState({ state: { ...answer, rooms: [shown] } });
		await act(async () => openPageTab("room", shown.id));
		const commits = vi.fn();
		await draw(
			<>
				<BotRoom room={shown} />
				<Profiler id="members" onRender={commits}>
					<RoomPanel view="room-members" />
				</Profiler>
			</>,
		);
		const activity = () => $('[data-room-member="rex"] [data-room-member-doing]')?.textContent;
		const row = { bot: "rex", tabId: "r", phase: "writing" as const };
		await live({ room: "r1", live: [{ ...row, at: 0, text: "First" }] });
		expect(activity()).toContain("Writing");
		commits.mockClear();
		await live({ room: "r1", live: [{ ...row, at: 5, text: " words" }] });
		expect(commits).not.toHaveBeenCalled();
		await live({ room: "r1", live: [{ ...row, phase: "tool", tool: "bash", at: 11, text: "" }] });
		expect(activity()).toContain("Using bash");
		await live({ room: "r1", ended: ["rex"] });
		expect(activity()).toBeUndefined();
		expect($('[data-bot-room-live="rex"] [data-working-arc]')).toBeNull();
	});

	it("leave the room itself nothing but the chat: no header, no tabs of its own", async () => {
		await draw(<BotRoom room={room()} />);
		expect($$('[data-bot-room] [role="tab"], [data-bot-room] header')).toEqual([]);
		expect($("[data-bot-room] .omp-composer-shell [data-bot-room-box]")).not.toBeNull();
	});

	const item = (number: number, owner: string, status: string, over: object = {}) => ({
		id: `i${number}`,
		bot: owner,
		number,
		status,
		title: `Task ${number}`,
		session: `/s/${owner}-home.jsonl`,
		sessionLinks: [],
		version: 1,
		createdAt: AT,
		updatedAt: AT,
		touched: 0,
		askedAt: null,
		lastEvent: 0,
		othersLast: 0,
		...over,
	});
	const closed = (number: number, owner: string, minute: number, over: object = {}) =>
		item(number, owner, "done", { closedAt: `2026-12-01T00:0${minute}:00Z`, ...over });
	const showItems = async (items: object[]) => {
		useBotsStore.setState({ state: { ...answer, items } as never });
		await act(async () => openPageTab("room", "r1"));
		await draw(<RoomPanel view="room-items" />);
	};
	const numbers = (list: string) =>
		$$(`[${list}] [data-inspector-item-name] > :first-child`).map(name => name.textContent);
	const row = (id: string) => $(`[data-inspector-open-item="${id}"], [data-inspector-done-item="${id}"]`);

	it("keeps the items panel still through posts but follows membership changes", async () => {
		const commits = vi.fn();
		await act(async () => openPageTab("room", "r1"));
		await draw(
			<Profiler id="items" onRender={commits}>
				<RoomPanel view="room-items" />
			</Profiler>,
		);
		expect($("[data-room-items]")).toBeTruthy();
		commits.mockClear();
		const group = { ...answer.rooms![0], lastSeq: 1, messages: [post(1, "owner", "next")] };
		await act(async () => useBotsStore.setState({ state: { ...answer, rooms: [group] } }));
		expect(commits).not.toHaveBeenCalled();
		await act(async () => useBotsStore.setState({ state: { ...answer, rooms: [{ ...group, members: ["ada"] }] } }));
		expect(commits).toHaveBeenCalled();
	});

	it("have their items in one flat list: at work, then waiting, planned and the newest done", async () => {
		await showItems([
			item(7, "ada", "planned", { project: "shop" }),
			item(4, "rex", "waiting"),
			item(9, "mina", "working", { project: "site" }),
			closed(1, "ada", 1),
			closed(2, "rex", 5, { project: "shop", usageTotal: 1200 }),
			closed(3, "mina", 3),
			closed(5, "ada", 4),
		]);
		expect(numbers("data-inspector-items")).toEqual(["#9", "#4", "#7"]);
		expect($("[data-room-items]")?.textContent).not.toMatch(/items|Working…/);
		expect(row("i9")?.textContent).toContain("In progress");
		expect($$("[data-room-item-list] [aria-expanded]:not([aria-haspopup])").map(entry => entry.textContent)).toEqual([
			"+1 more",
		]);
		// Each with its bot's face and its project; a plain row says its state, a closed one its tokens.
		expect(row("i9")?.querySelector("[data-bot-face]")?.getAttribute("data-bot-face")).toBe("mina");
		expect(row("i9")?.querySelector("[data-inspector-item-project]")?.textContent).toBe("site");
		expect(row("i7")?.textContent).toMatch(/#7 Task 7.*shop.*Planned/);
		expect(row("i9")?.querySelectorAll("[data-item-project-mark]")).toHaveLength(1);
		expect(row("i2")?.querySelectorAll("[data-item-project-mark]")).toHaveLength(1);
		expect(row("i4")?.querySelector("[data-inspector-item-project], [data-item-project-mark]")).toBeNull();
		expect(numbers("data-inspector-done-items")).toEqual(["#2", "#5", "#3"]);
		expect(row("i2")?.textContent).toMatch(/shop.*Done.*1\.2K/i);
		await click($("[data-inspector-done-more]"));
		expect(numbers("data-inspector-done-earlier")).toEqual(["#1"]);
		// An item opens in the list's place and comes back to it.
		await click(row("i4")?.querySelector("button"));
		expect(useItemsUi.getState().open.r1).toContain("i4");
	});

	it("orders the stages chosen by different members without worker tabs or review evidence", async () => {
		await showItems([
			item(1, "ada", "working", { stage: "merge" }),
			item(2, "rex", "working", { stage: "review" }),
			item(3, "mina", "working"),
		]);
		expect(numbers("data-inspector-items")).toEqual(["#3", "#2", "#1"]);
		expect(row("i2")?.textContent).toContain("In review");
		expect(row("i1")?.textContent).toContain("Ready to merge");
	});

	it("puts questions ahead of waits, keeps reminders timed and excludes canceled rows across members", async () => {
		const snoozedUntil = "2999-01-01T00:00:00Z";
		await showItems([
			item(7, "ada", "needs_you"),
			item(1, "rex", "waiting"),
			item(2, "mina", "working", { snoozedUntil }),
			item(3, "ada", "planned", { startup: "queued" }),
			item(4, "rex", "working", { stale: true }),
			item(5, "mina", "canceled", { closedAt: AT }),
			item(6, "rex", "needs_you", { snoozedUntil }),
			closed(8, "ada", 1),
			item(9, "rex", "working", { stage: "merge" }),
			item(10, "ada", "working", { stage: "review" }),
		]);
		expect(numbers("data-inspector-items")).toEqual(["#7", "#6", "#4", "#10", "#9", "#1", "#2", "#3"]);
		expect(row("i7")?.querySelector('[data-item-glyph="needs_you"]')).not.toBeNull();
		expect(row("i6")?.textContent).toMatch(/Until .*\d:\d\d/);
		expect(row("i2")?.textContent).toContain("Waiting");
		expect(row("i3")?.textContent).toContain("Planned");
		expect(row("i3")?.textContent).toContain("Queued");
		expect(row("i4")?.textContent).toContain("In progress");
		expect(row("i5")).toBeNull();
		expect(numbers("data-inspector-done-items")).toEqual(["#8"]);
	});

	it("are called into the box and have their items picked out from their row", async () => {
		await showItems([item(1, "ada", "planned"), item(2, "rex", "planned")]);
		await showMembers();
		await click(button("Mention Rex"));
		await draw(<BotRoom room={room()} />);
		expect(Reflect.get(box() as object, "value")).toBe("@Rex ");
		await type("");
		await showItems([item(1, "ada", "planned"), item(2, "rex", "planned")]);
		await draw(<RoomPanel view="room-members" />);
		await click(button("Only Rex's items"));
		expect(useUiStore.getState().panelTab).toBe("room-items");
		await draw(<RoomPanel view="room-items" />);
		expect(numbers("data-inspector-items")).toEqual(["#2"]);
		expect(button("Filter (1 selected)")).toBeTruthy();
		await click(button("Clear filters"));
		expect(button("Clear filters")).toBeUndefined();
		expect(numbers("data-inspector-items")).toEqual(["#1", "#2"]);
	});

	it("say what they have at hand and what they run on", async () => {
		const [ada, ...others] = BOTS;
		const runs = { backend: { kind: "provider_cli", provider: "codex" }, modelId: "gpt-6-codex", effort: "high" };
		answer = { ...answer, bots: [{ ...ada, runs } as Bot, ...others] };
		useBotsStore.setState({
			state: { ...answer, items: [item(1, "ada", "waiting"), item(2, "ada", "waiting")] } as never,
		});
		await act(async () => openPageTab("room", "r1"));
		await draw(<RoomPanel view="room-members" />);
		expect($('[data-room-member="ada"] [data-bot-count="waiting"]')?.textContent).toBe("2");
		expect($('[data-room-member="ada"] [data-room-member-model]')?.textContent).toMatch(/6.*High/);
		// Nothing at hand and no model known: its name and its buttons.
		expect($('[data-room-member="rex"] [data-bot-count]')).toBeNull();
		expect($('[data-room-member="rex"] [data-list-row-description]')).toBeNull();
	});

	it("have their items in one list also when each is on another paired computer", async () => {
		const far = (id: string, name: string, device: string) => ({ ...bot(id, name), device });
		const item = (number: number, owner: string, device?: string) => ({
			id: `i-${owner}`,
			bot: owner,
			number,
			status: "working",
			title: `Task of ${owner}`,
			session: `/s/${owner}-home.jsonl`,
			sessionLinks: [],
			version: 1,
			createdAt: AT,
			updatedAt: AT,
			touched: 0,
			askedAt: null,
			lastEvent: 0,
			othersLast: 0,
			...(device && { device }),
		});
		const shown = room({ members: ["sf", "lap"], replyMode: "bot:sf", threads: {} });
		const bots = [bot("ada", "Ada"), far("sf", "Studio", "desk"), far("lap", "Lap", "book")];
		const items = [item(1, "ada"), item(2, "sf", "desk"), item(3, "lap", "book")];
		useBotsStore.setState({ state: { ...answer, bots, items, rooms: [shown] } as never });
		await act(async () => openPageTab("room", shown.id));
		await draw(<RoomPanel view="room-items" />);
		const list = $("[data-room-items]")?.textContent;
		expect(list).toContain("Task of sf");
		expect(list).toContain("Task of lap");
		expect(list).not.toContain("Task of ada");
	});
});

describe("whom a post is for", () => {
	const say = (messages: RoomMessage[]) => draw(<BotRoom room={room({ messages, lastSeq: messages.length })} />);
	const to = (seq: number) => $(`[data-bot-room-post="${seq}"] [data-bot-room-to]`);
	const faces = (seq: number) =>
		$$(`[data-bot-room-post="${seq}"] [data-bot-room-to] [data-bot-face]`).map(face =>
			face.getAttribute("data-bot-face"),
		);
	const chips = (seq: number) => $$(`[data-bot-room-post="${seq}"] [data-room-mention]`).map(chip => chip.textContent);

	it("names the bots a bot asks behind its own name, and nobody behind an answer to the owner", async () => {
		await say([
			post(1, "owner", "@Ada go", [turn("ada", "replied")]),
			post(2, "ada", "@Rex and @Mina, look", [turn("rex", "replied"), turn("mina", "replied")]),
			post(3, "ada", "@all look", [turn("rex", "replied"), turn("mina", "replied")]),
			post(4, "ada", "Done, thanks to @Rex"),
		]);
		expect(to(1)).toBeNull();
		expect(to(2)?.textContent).toBe("Rex+1");
		expect(to(2)?.getAttribute("aria-label")).toBe("to: Rex, Mina");
		expect(to(2)?.getAttribute("title")).toBe("Rex, Mina");
		expect(to(3)?.textContent).toBe("all");
		expect(to(3)?.getAttribute("aria-label")).toBe("to: Rex, Mina");
		expect(faces(2)).toEqual(["rex", "mina"]);
		expect(faces(3)).toEqual(["rex", "mina"]);
		expect(to(4)).toBeNull();
		await click(to(2)?.querySelector<HTMLElement>("button"));
		expect(Reflect.get(box() as object, "value")).toBe("@Rex ");
		// The count lists every bot asked, each to be called.
		await click(to(2)?.querySelector<HTMLElement>("[data-bot-room-to-rest]"));
		const listed = $$("[data-menu-item]");
		expect(listed.map(entry => entry.textContent)).toEqual(["Rex", "Mina"]);
		await click(listed[1]);
		expect(Reflect.get(box() as object, "value")).toBe("@Rex @Mina ");
	});

	it("shows the face each bot asked has: its own, a paired computer's, its seed's, and none once it left", async () => {
		const looks: Bot[] = [
			{ ...BOTS[0], avatarColor: "mint", avatarShape: "cloud" },
			BOTS[1],
			{ ...bot("lap", "Ada of the laptop"), device: "laptop", avatarShape: "cat" },
		];
		useBotsStore.setState({ state: { ...answer, bots: looks } });
		const roster = [
			{ id: "ada", name: "Ada" },
			{ id: "rex", name: "Rex" },
			{ id: "lap", name: "Ada of the laptop", device: "laptop" },
			{ id: "far", name: "Far", device: "elsewhere" },
		];
		const members = roster.map(({ id }) => id);
		const asked = (id: string) => turn(id, "replied", { name: id === "gone" ? "Gone" : id });
		const messages = [
			post(1, "rex", "@Ada look", [asked("ada")]),
			post(2, "rex", "look", [asked("lap"), asked("far")]),
			post(3, "rex", "look", [asked("gone")]),
			post(4, "rex", "look", [asked("gone"), asked("ada"), asked("lap"), asked("far")]),
		];
		await draw(<BotRoom room={room({ members, roster, messages, lastSeq: 4 })} />);
		const shape = (seq: number) => to(seq)?.querySelector("[data-bot-face]")?.getAttribute("data-face-shape");
		expect([shape(1), shape(2)]).toEqual(["cloud", "cat"]);
		expect([1, 2, 3, 4].map(faces)).toEqual([["ada"], ["lap", "far"], [], ["ada", "lap", "far"]]);
		expect(to(3)?.textContent).toBe("Gone");
		expect(to(4)?.textContent).toBe("Gone+3");
	});

	it("names the bots a post really asked when it quotes the everyone address as code", async () => {
		await say([
			post(1, "ada", "@Rex, `@all` asks everyone", [turn("rex", "replied")]),
			post(2, "ada", "@Rex, see\n\n```\n@all\n```", [turn("rex", "replied")]),
			post(3, "ada", "`x` @all, `y`", [turn("rex", "replied"), turn("mina", "replied")]),
		]);
		expect([1, 2, 3].map(seq => to(seq)?.textContent)).toEqual(["Rex", "Rex", "all"]);
	});

	it("marks the members and everyone a post calls, never code, an address or a stranger", async () => {
		await say([
			post(1, "owner", "@Ada, @all and @Ghost: ada@Rex.dev"),
			post(2, "ada", "@Rex님 `@Mina`\n\n~~~\n@Mina\n~~~\n\n[@Mina](https://a.dev) **@mina**"),
		]);
		expect(chips(1)).toEqual(["@Ada", "@all"]);
		expect(chips(2)).toEqual(["@Rex", "@mina"]);
		await type("hey");
		await click($('[data-bot-room-post="2"] [data-room-mention="Mina"]'));
		expect(Reflect.get(box() as object, "value")).toBe("hey @Mina ");
	});

	it("folds only a long post of one bot to another", async () => {
		const long = ["one", "two", "three", "four"].join("\n");
		await say([
			post(1, "owner", long, [turn("ada", "replied")]),
			post(2, "ada", long, [turn("rex", "replied")]),
			post(3, "rex", "one\ntwo", [turn("ada", "replied")]),
			post(4, "ada", long),
			post(5, "rex", "one\ntwo\nthree", [turn("ada", "replied")]),
		]);
		const posts = (inside: string) =>
			$$(inside).map(entry => entry.closest("[data-bot-room-post]")?.getAttribute("data-bot-room-post"));
		expect(posts("[data-bot-room-aside]")).toEqual(["2", "3", "5"]);
		expect(posts("[data-bot-room-fold]")).toEqual(["2", "5"]);
		const fold = () => $('[data-bot-room-post="2"] [data-folded]');
		expect(fold()).not.toBeNull();
		await click(button("Show more"));
		expect(fold()).toBeNull();
		await click(button("Show less"));
		expect(fold()).not.toBeNull();
	});

	it("shows whole what a member answers the owner, also when its leader gets it", async () => {
		const long = ["one", "two", "three", "four", "five", "six"].join("\n");
		const said = (seq: number, text: string, hops: number) => ({
			...post(seq, "rex", text, [turn("ada", "replied")]),
			hops,
		});
		await say([
			post(1, "owner", "@Rex report", [turn("rex", "replied")]),
			said(2, long, 1),
			said(3, `@Ada ${long}`, 1),
			said(4, long, 2),
		]);
		const aside = $$("[data-bot-room-aside]").map(entry =>
			entry.closest("[data-bot-room-post]")?.getAttribute("data-bot-room-post"),
		);
		expect(aside).toEqual(["3", "4"]);
		// It still says who gets it.
		expect($('[data-bot-room-post="2"] [data-bot-room-to]')?.textContent).toContain("Ada");
	});
});

describe("what a bot is still writing", () => {
	const LONG = "@Rex look\n\none\n\ntwo\n\nthree\n\nfour";
	const by = (seq: number, author: string, text: string, root: number, turns: RoomTurn[]): RoomMessage => ({
		...post(seq, author, text, turns),
		root,
	});
	const show = (messages: RoomMessage[]) => draw(<BotRoom room={room({ messages, lastSeq: messages.length })} />);
	const writes = (id: string, text: string) =>
		live({ room: "r1", reset: true, live: [{ bot: id, tabId: id, phase: "writing", at: 0, text }] });
	const row = (id: string) => $(`[data-bot-room-live="${id}"]`);
	const line = (id: string) => row(id)?.querySelector("[data-bot-room-line]")?.textContent;
	const to = (id: string) => row(id)?.querySelector("[data-bot-room-to]")?.textContent;
	const ownerAsks = (state: RoomTurn["state"]) => by(1, "owner", "go", 1, [turn("ada", state)]);

	it("keeps a leader's repeated address folded through posting and reload without a second question", async () => {
		const history = [
			ownerAsks("replied"),
			by(2, "ada", "@Rex look", 1, [turn("rex", "replied")]),
			by(3, "rex", "Checked", 1, [turn("ada", "asked")]),
			by(4, "ada", "Status for the owner\nnext\nmore", 1, []),
		];
		await show(history);
		await writes("ada", "@Rex\n");
		expect(to("ada")).toBe("Rex");
		await writes("ada", LONG);
		expect.soft(to("ada")).toBe("Rex");
		expect.soft(line("ada")).toBeDefined();

		const posted = [
			...history.slice(0, 2),
			by(3, "rex", "Checked", 1, [turn("ada", "replied")]),
			history[3],
			{ ...by(5, "ada", LONG, 1, []), hops: 3 },
		];
		for (const messages of [posted, structuredClone(posted)]) {
			await show(messages);
			expect($('[data-bot-room-post="4"] [data-bot-room-aside]')).toBeNull();
			expect.soft($('[data-bot-room-post="5"] [data-bot-room-to]')?.textContent).toBe("Rex");
			expect.soft($('[data-bot-room-post="5"] [data-bot-room-fold]')?.textContent).toBe("Show more");
			await draw(null);
		}
	});

	it("is one line once it calls a bot, and two once it is posted", async () => {
		await show([ownerAsks("asked")]);
		await writes("ada", LONG);
		expect(line("ada")).toBe("@Rex look one two three four");
		expect(to("ada")).toBe("Rex");
		expect(row("ada")?.querySelector("[data-bot-room-doing]")?.textContent).toContain("Writing");
		await show([ownerAsks("replied"), by(2, "ada", LONG, 1, [turn("rex", "asked")])]);
		expect(row("ada")).toBeNull();
		expect($('[data-bot-room-post="2"] [data-folded]')).not.toBeNull();
	});

	it("has Show more on its second line, Show less under its words, and neither when it is short", async () => {
		const posted = (text: string) => [ownerAsks("replied"), by(2, "ada", text, 1, [turn("rex", "asked")])];
		await show(posted(LONG));
		const toggle = () => $('[data-bot-room-post="2"] [data-bot-room-fold]');
		// `.omp-room-more` lays it over the end of the last line (`e2e/bot-group-fold.e2e.ts` measures where).
		expect(toggle()?.textContent).toBe("Show more");
		expect(toggle()?.closest(".omp-room-more")).not.toBeNull();
		expect(toggle()?.getAttribute("aria-expanded")).toBe("false");
		expect(toggle()?.getAttribute("aria-controls")).toBe($('[data-bot-room-post="2"] [data-folded]')?.id);
		await click(toggle());
		expect(toggle()?.textContent).toBe("Show less");
		expect(toggle()?.closest(".omp-room-more")).toBeNull();
		expect(toggle()?.getAttribute("aria-expanded")).toBe("true");
		await click(toggle());
		expect(toggle()?.closest(".omp-room-more")).not.toBeNull();
		await draw(null);
		await show(posted("@Rex look\n\none"));
		expect($('[data-bot-room-post="2"] [data-bot-room-aside]')).not.toBeNull();
		expect(toggle()).toBeNull();
	});

	it("stays open through its post when the owner opened it, and only that one", async () => {
		await show([ownerAsks("asked")]);
		await writes("ada", LONG);
		await click(button("Show more"));
		expect(line("ada")).toBeUndefined();
		await writes("ada", `${LONG}\n\nfive`);
		expect(row("ada")?.textContent).toContain("five");
		expect(button("Show less")).toBeDefined();
		const posted = [ownerAsks("replied"), by(2, "ada", LONG, 1, [turn("rex", "asked")])];
		await show(posted);
		expect($('[data-bot-room-post="2"] [data-bot-room-fold]')?.getAttribute("aria-expanded")).toBe("true");
		// The next one starts as every other does.
		await show([...posted, by(3, "owner", "again", 3, [turn("ada", "asked")])]);
		await writes("ada", LONG);
		expect(line("ada")).toBeDefined();
	});

	it("is whole while it is for the owner", async () => {
		await show([ownerAsks("asked")]);
		for (const text of ["one\n\ntwo\n\nthree\n\nfour", "see `@Rex", "see\n\n```\n@Rex", "mail a@Rex.dev"]) {
			await writes("ada", text);
			expect(row("ada")?.querySelector(".omp-room-text"), text).not.toBeNull();
			expect(row("ada")?.querySelector("[data-bot-room-aside]"), text).toBeNull();
			expect(to("ada"), text).toBeUndefined();
		}
	});

	it("shows a member at the question that is with it, also when an older post came to it later", async () => {
		const late = by(2, "rex", "Found two.", 1, [turn("ada", "asked")]);
		await show([
			by(1, "owner", "@Rex audit", 1, [turn("rex", "replied")]),
			late,
			by(3, "owner", "@Ada news?", 3, [turn("ada", "asked", { delivered: true })]),
		]);
		await writes("ada", "Not yet");
		expect(row("ada")?.querySelector(".omp-room-text")).not.toBeNull();
		// The leader's own words on a member's report are for the owner.
		await show([by(1, "rex", "Found two.", 1, [turn("ada", "asked")])]);
		await writes("ada", "Thanks");
		expect(row("ada")?.querySelector(".omp-room-text")).not.toBeNull();
		expect(to("ada")).toBeUndefined();
	});

	it("is one line from its first word when only a bot asked it", async () => {
		const asked = [ownerAsks("replied"), by(2, "ada", "@Rex look", 1, [turn("rex", "asked")])];
		await show(asked);
		await writes("rex", "I looked");
		expect(line("rex")).toBe("I looked");
		expect(to("rex")).toBe("Ada");
		// Asked by another member, it still answers the leader; without one, who asked.
		const further = [...asked.slice(0, 1), by(2, "mina", "@Rex look", 1, [turn("rex", "asked")])];
		await show(further);
		await writes("rex", "I looked");
		expect(to("rex")).toBe("Ada");
		await draw(<BotRoom room={room({ messages: further, lastSeq: 2, replyMode: "mentions" })} />);
		expect(to("rex")).toBe("Mina");
		// The owner asked Ada, which cannot ask Rex again: what it writes now is the report.
		await show([
			ownerAsks("replied"),
			by(2, "ada", "@Rex look", 1, [turn("rex", "replied")]),
			by(3, "rex", "@Ada done", 1, [turn("ada", "asked")]),
		]);
		await writes("ada", "Done, thanks to @Rex");
		expect(row("ada")?.querySelector(".omp-room-text")).not.toBeNull();
		expect(row("ada")?.querySelector("[data-bot-room-aside]")).toBeNull();
	});
});

describe("the model of a group", () => {
	const claude = { kind: "provider_cli", provider: "claude_code" } as const;
	const model = (id: string, name: string, reasoningEfforts: string[]) => ({
		id,
		name,
		provider: "anthropic",
		reasoningEfforts,
	});
	const account = {
		id: "acc",
		kind: "cli",
		label: "Claude",
		enabled: true,
		backend: claude,
		status: { state: "ready" },
		storage: { kind: "cli_home" },
		cachedModels: [
			model("claude-opus-5-6", "Claude Opus 5.6", ["low", "high"]),
			model("claude-haiku-5-5", "Claude Haiku 5.5", ["low", "medium"]),
		],
	};
	const onModel = (modelId: string, effort?: string) => ({ runs: { backend: claude, modelId, effort } });
	const chip = () => $("[data-bot-room-box] [data-model-chip]");
	const show = async (bots: Bot[], over: Partial<Room> = {}) => {
		answer = { ...answer, bots };
		useBotsStore.setState({ state: answer as never });
		Reflect.set(Reflect.get(window, "omp"), "accounts", {
			list: async () => ({ accounts: [account], revision: 1 }),
		});
		useAccountsStore.setState({ accounts: [account] as never, loaded: true });
		await draw(<BotRoom room={room(over)} />);
	};
	afterEach(() => {
		Reflect.deleteProperty(Reflect.get(window, "omp"), "accounts");
		useAccountsStore.getState().reset();
	});

	it("is its leader's", async () => {
		const [ada, rex, mina] = BOTS;
		const bots = [
			{ ...ada, ...onModel("claude-opus-5-6", "high") },
			{ ...rex, ...onModel("claude-haiku-5-5") },
			mina,
		];
		await show(bots, { replyMode: "bot:rex" });
		expect(chip()?.textContent).toBe("Haiku 5.5");
		await draw(<BotRoom room={room()} />);
		expect(chip()?.textContent).toBe("Opus 5.6· High");
	});

	it("sends a level-only pick for the leader's model when members differ", async () => {
		const [ada, rex] = BOTS;
		await show([
			{ ...ada, ...onModel("claude-opus-5-6", "low") },
			{ ...rex, ...onModel("claude-haiku-5-5", "medium") },
		]);
		await click(chip());
		await act(async () => void (await import("./RoomModelPicker")));
		await flush();
		await click($('[data-thinking-option="high"]'));
		await flush();
		expect(command.mock.calls.map(([request]) => request)).toEqual([
			{ action: "roomModel", id: "r1", model: { backend: claude, modelId: "claude-opus-5-6", effort: "high" } },
		]);
	});

	it("goes to every member with the level kept, and says who did not take it", async () => {
		await show(BOTS.map(entry => ({ ...entry, ...onModel("claude-opus-5-6", "low") })));
		answer = {
			...answer,
			roomModelNotSet: [
				{ bot: "rex", name: "Rex", reason: "offline" },
				{ bot: "mina", name: "Mina", reason: "failed" },
			],
		};
		await click(chip());
		await act(async () => void (await import("./RoomModelPicker")));
		await flush();
		await click($('[data-model-option][data-model-id="claude-haiku-5-5"]'));
		await flush();
		expect(command.mock.calls.map(([request]) => request)).toEqual([
			{ action: "roomModel", id: "r1", model: { backend: claude, modelId: "claude-haiku-5-5", effort: "low" } },
		]);
		expect($("[data-bot-room-model-picker]")).toBeNull();
		expect(useToastStore.getState().toasts.at(-1)?.message).toBe("Not changed for Rex (offline), Mina");
	});
});

describe("a paired computer's group", () => {
	const mini = (online = true) => ({ device: "mini", name: "Mini", online, bots: [], items: [] });
	/** Mini's own bot, this computer's Ada, and one of a computer this one is not paired with. */
	const far = { ...bot("far", "Far"), device: "mini" };
	const theirs = (over: Partial<Room> = {}) =>
		room({
			device: "mini",
			members: ["far", "ada", "ghost"],
			roster: [
				{ id: "far", name: "Far", device: "mini" },
				{ id: "ada", name: "Ada" },
				{ id: "ghost", name: "Ghost", device: "third" },
			],
			replyMode: "bot:ghost",
			...over,
		});
	const list = (online: boolean, rooms: Room[]) => {
		answer = { ...answer, bots: [...BOTS, far], rooms, remote: [mini(online)] };
		useBotsStore.setState({ state: answer as never });
	};
	const requests = () => command.mock.calls.map(([request]) => request);

	it("tracks the paired member's own summary with no open tab and clears its work on disconnect", async () => {
		const group = room({
			members: ["far"],
			roster: [far],
			threads: { far: "same-path" },
			messages: [post(1, "owner", "hi", [turn("far", "asked", { delivered: true })])],
		});
		list(true, [group]);
		useHostedSessionsStore.setState({ summaries: { "": { version: "1", sessions: [summary("same-path")] } } });
		const active = () => $('[data-bot-room-live="far"] [data-working-arc="turn"]');
		await draw(<BotRoom room={group} />);
		expect(active()).toBeNull();
		await act(async () =>
			useHostedSessionsStore.setState({ summaries: { mini: { version: "1", sessions: [summary("same-path")] } } }),
		);
		expect(active()).not.toBeNull();
		await act(async () => list(false, [group]));
		expect(active()).toBeNull();
		expect(useTabsStore.getState().tabs).toHaveLength(0);
	});

	it("is watched, written to and stopped on that computer, never the group here of the same id", async () => {
		const asked = theirs({ messages: [post(1, "owner", "go", [turn("far", "asked")])], lastSeq: 1, ownerSeen: 1 });
		list(true, [room(), asked]);
		await draw(<BotRoom room={asked} />);
		expect(watchRoom.mock.calls).toEqual([["r1", "mini"]]);
		const writing = { bot: "far", tabId: "a", phase: "writing" as const, at: 0 };
		await live({ room: "r1", reset: true, live: [{ ...writing, text: "Of the room here" }] });
		await live({ room: "r1", device: "mini", reset: true, live: [{ ...writing, text: "Of Mini's" }] });
		expect($('[data-bot-room-live="far"]')?.textContent).toContain("Of Mini's");
		await click(button("Stop Far"));
		// A member no list here has can be named all the same.
		await type("@gh");
		expect(optionNames()).toEqual(["Ghost"]);
		await key("Tab");
		await key("Enter");
		expect(requests()).toEqual([
			{ action: "roomStop", id: "r1", device: "mini", bot: "far" },
			{ action: "roomPost", id: "r1", device: "mini", text: "@Ghost", messageId: expect.any(String) },
		]);
	});

	it("reads its files from that computer", async () => {
		statted.length = 0;
		const attachments = [{ name: "notes.txt", path: "r1/u1/notes.txt", mimeType: "text/plain", size: 9 }];
		const posted = theirs({ messages: [{ ...post(1, "owner", ""), attachments }], lastSeq: 1, ownerSeen: 1 });
		list(true, [posted]);
		await draw(<BotRoom room={posted} />);
		await flush();
		expect(new Set(statted)).toEqual(new Set(["~rooms:mini"]));
	});

	it("is marked read there once its end is on screen, and never by a group that does not say", async () => {
		const unread = theirs({ messages: [post(1, "ghost", "Done")], lastSeq: 1, ownerSeen: 0 });
		list(true, [unread]);
		await draw(<BotRoom room={unread} />);
		// Its author, a bot no list here has, is named and has its face.
		expect($('[data-bot-room-post="1"]')?.textContent).toContain("Ghost");
		expect($('[data-bot-room-post="1"] [data-bot-avatar]')).not.toBeNull();
		expect(requests()).toEqual([{ action: "roomSeen", id: "r1", device: "mini", seq: 1 }]);
		command.mockClear();
		await draw(<BotRoom key="old" room={theirs({ messages: [post(1, "far", "Done")], lastSeq: 1 })} />);
		expect(command).not.toHaveBeenCalled();
	});

	it("can be read but not changed while that computer is away", async () => {
		const asked = theirs({
			messages: [post(1, "owner", "go", [turn("far", "asked")])],
			lastSeq: 1,
			ownerSeen: 0,
		});
		list(false, [asked]);
		await draw(<BotRoom room={asked} />);
		expect($("[data-bot-room-away]")?.textContent).toContain("Mini is offline");
		await type("hello");
		await key("Enter");
		expect(Reflect.get(box() as object, "value")).toBe("hello");
		expect(button("Send")?.hasAttribute("disabled")).toBe(true);
		expect(button("Stop all")).toBeUndefined();
		expect(button("Stop Far")).toBeUndefined();
		expect(command).not.toHaveBeenCalled();
		await type("");
		await act(async () => openPageTab("room", "mini\0r1"));
		await draw(<RoomPanel view="room-members" />);
		expect(button("Edit group…")?.hasAttribute("disabled")).toBe(true);
		expect(button("Delete group")?.hasAttribute("disabled")).toBe(true);
	});

	it("lists every member in the panel, and keeps one unknown here through an edit", async () => {
		list(true, [room({ members: ["rex"] }), theirs()]);
		await act(async () => openPageTab("room", "mini\0r1"));
		await draw(
			<>
				<RoomPanel view="room-members" />
				<BotDialogs />
			</>,
		);
		expect($$("[data-room-member]").map(row => row.getAttribute("data-room-member"))).toEqual([
			"far",
			"ada",
			"ghost",
		]);
		expect(Reflect.get(handlers($("[data-room-mode]")), "value")).toBe("bot:ghost");
		await click(button("Edit group…"));
		// Rex is in the group here: a bot is in one group on whichever computer.
		expect($$("[data-bot-group-member]").map(row => row.getAttribute("data-bot-group-member"))).toEqual([
			"ada",
			"mina",
			"far",
			"ghost",
		]);
		await act(async () =>
			handlers($('[data-bot-group-member="mina"] input')).onChange({ target: { checked: true } }),
		);
		await act(async () => handlers($("[data-bot-group-dialog]")).onSubmit({ preventDefault() {} }));
		expect(requests()).toEqual([
			{
				action: "roomUpdate",
				id: "r1",
				device: "mini",
				name: "Crew",
				bots: ["far", "ada", "ghost", "mina"],
				replyMode: "bot:ghost",
			},
		]);
	});

	it("opens where a new one was made", async () => {
		list(true, []);
		await draw(<BotDialogs />);
		await act(async () => useBotDialogs.setState({ dialog: { kind: "group" } }));
		await act(async () => handlers($('[data-bot-group-member="far"] input')).onChange({ target: { checked: true } }));
		await act(async () =>
			handlers($('[data-bot-group-dialog] input:not([type="checkbox"])')).onChange({
				target: { value: "Far crew" },
			}),
		);
		answer = { ...answer, madeRoom: { id: "r9", device: "mini" } };
		await act(async () => handlers($("[data-bot-group-dialog]")).onSubmit({ preventDefault() {} }));
		expect(useUiStore.getState().pageTab).toBe(pageTabId("room", "mini\0r9"));
	});
});

describe("making and changing a group", () => {
	it("never turns an edit into a create when the owner changes mid-edit", async () => {
		await draw(<BotDialogs />);
		await act(async () => useBotDialogs.setState({ dialog: { kind: "group", room: "r1" } }));
		expect($("[data-bot-group-dialog]")).toBeTruthy();
		await act(async () => useBotsStore.setState({ state: { ...answer, rooms: [room({ device: "mini" })] } }));
		expect($("[data-bot-group-dialog]")).toBeNull();
		expect($('[role="alert"]')?.textContent).toBe("This group is gone");
		expect(command).not.toHaveBeenCalled();
	});

	const pick = (id: string, checked: boolean) =>
		act(async () => handlers($(`[data-bot-group-member="${id}"] input`)).onChange({ target: { checked } }));

	it("opens New group from the sidebar and leads with the first bot picked", async () => {
		useBotsStore.setState({ state: { ...answer, rooms: [room({ members: ["ada"] })] } });
		await draw(
			<>
				<SidebarBotGroups entries={[]} member={() => null} rooms={[room()]} />
				<BotDialogs />
			</>,
		);
		await click($("[data-bot-group-new]"));
		await pick("rex", true);
		await pick("mina", true);
		await act(async () =>
			handlers($('[data-bot-group-dialog] input:not([type="checkbox"])')).onChange({
				target: { value: "Night crew" },
			}),
		);
		// Another group can have the very name.
		const twin = room({ id: "twin", name: "Night crew", device: "mini" });
		answer = { ...answer, rooms: [twin, room({ id: "r2", name: "Night crew" })], madeRoom: { id: "r2" } };
		await act(async () => handlers($("[data-bot-group-dialog]")).onSubmit({ preventDefault() {} }));
		expect(command.mock.calls).toEqual([
			[
				{
					action: "roomCreate",
					name: "Night crew",
					bots: ["rex", "mina"],
					replyMode: "bot:rex",
				},
			],
		]);
		expect(useUiStore.getState()).toMatchObject({ destination: "tab", pageTab: pageTabId("room", "r2") });
	});

	/** The choice `Who answers` shows, as a browser draws it: the option its value names. */
	const leader = () => {
		const value: unknown = Reflect.get(handlers($("[data-bot-group-mode]")), "value");
		return $$("[data-bot-group-mode] option").find(option => option.getAttribute("value") === value)?.textContent;
	};
	const rename = (value: string) =>
		act(async () =>
			handlers($('[data-bot-group-dialog] input:not([type="checkbox"])')).onChange({ target: { value } }),
		);
	const submit = () => act(async () => handlers($("[data-bot-group-dialog]")).onSubmit({ preventDefault() {} }));
	const lead = (value: string) =>
		act(async () => handlers($("[data-bot-group-mode]")).onChange({ target: { value } }));

	it("names the bot that leads, never the group, and every bot picked", async () => {
		// The owner's case: a paired computer's bot has the very name the group gets.
		const far = { ...bot("far", "Night crew"), device: "desk" };
		const remote = [{ device: "desk", name: "Desktop", online: true, bots: [far], items: [] }];
		useBotsStore.setState({ state: { ...answer, bots: [...BOTS, far], remote, rooms: [] } as never });
		await draw(<BotDialogs />);
		await act(async () => useBotDialogs.setState({ dialog: { kind: "group" } }));
		await rename("Night crew");
		await pick("rex", true);
		await pick("mina", true);
		expect(leader()).toBe("Rex first");
		expect($("[data-bot-group-picked]")?.textContent).toBe("2 picked: Rex, Mina");
		await lead("bot:mina");
		expect(leader()).toBe("Mina first");
		// That bot says whose it is, so it does not read as the group.
		await pick("far", true);
		await lead("bot:far");
		expect(leader()).toBe("Night crew (Desktop) first");
		expect($("[data-bot-group-picked]")?.textContent).toBe("3 picked: Rex, Mina, Night crew");
		expect($$("[data-bot-group-dialog] select")).toHaveLength(1);
		// Two to a row where there is room, one on a phone; a long name or specialty is cut inside its cell.
		const cell = $('[data-bot-group-member="far"]');
		expect(cell?.parentElement?.className).toMatch(/grid-cols-1.*sm:grid-cols-2/);
		expect(cell?.className).toContain("min-w-0");
		expect(cell?.querySelector(".truncate")?.textContent).toBe("Night crew");
	});

	it("makes a group of paired computers' bots alone", async () => {
		const far = (id: string, name: string, device: string) => ({ ...bot(id, name), device });
		const bots = [far("sf", "Studio", "desk"), far("am", "Auto", "desk"), far("lap", "Lap", "book")];
		const remote = [
			{ device: "desk", name: "Desktop", online: true, bots: bots.slice(0, 2), items: [] },
			{ device: "book", name: "Laptop", online: false, bots: bots.slice(2), items: [] },
		];
		answer = { ...answer, bots, remote, rooms: [] } as never;
		useBotsStore.setState({ state: answer });
		await draw(<BotDialogs />);
		await act(async () => useBotDialogs.setState({ dialog: { kind: "group" } }));
		await rename("Night crew");
		for (const { id } of bots) await pick(id, true);
		expect(leader()).toBe("Studio (Desktop) first");
		const made = room({ id: "r2", name: "Night crew", members: ["sf", "am", "lap"] });
		answer = { ...answer, rooms: [made], madeRoom: { id: "r2" } };
		await submit();
		expect(command.mock.calls).toEqual([
			[{ action: "roomCreate", name: "Night crew", bots: ["sf", "am", "lap"], replyMode: "bot:sf" }],
		]);
		expect(useUiStore.getState()).toMatchObject({ destination: "tab", pageTab: pageTabId("room", "r2") });
	});

	it("says why a change was refused in its own words, never with main's tag", async () => {
		await draw(<BotDialogs />);
		await act(async () => useBotDialogs.setState({ dialog: { kind: "group", room: "r1" } }));
		const said = async (message: string) => {
			command.mockRejectedValueOnce(new Error(message));
			await submit();
			return $("[data-bot-group-dialog]")?.textContent ?? "";
		};
		const grouped = await said('[room_bot_grouped] Rex is already in the group "Other".');
		expect(grouped).toContain("One of those bots is already in another group.");
		expect(grouped).not.toMatch(/room_bot_grouped|Rex is already/);
		const other = await said("Error invoking remote method 'bots:command': Error: [tool_error] The list is full.");
		expect(other).toContain("The list is full.");
		expect(other).not.toMatch(/tool_error|invoking/);
		expect(await said("[tool_error] ")).toContain("Something went wrong");
	});

	it("counts no member that is on no computer any more", async () => {
		answer = { ...answer, rooms: [room({ members: ["gone"], replyMode: "bot:gone" })] };
		useBotsStore.setState({ state: answer });
		await draw(<BotDialogs />);
		await act(async () => useBotDialogs.setState({ dialog: { kind: "group", room: "r1" } }));
		await submit();
		expect(command).not.toHaveBeenCalled();
		await pick("rex", true);
		await submit();
		expect(command.mock.calls[0][0]).toMatchObject({ bots: ["gone", "rex"], replyMode: "bot:rex" });
	});

	it("offers only this group's bots and those in no group", async () => {
		const offered = () => $$("[data-bot-group-member]").map(row => row.getAttribute("data-bot-group-member"));
		const show = async (rooms: Room[], id?: string) => {
			useBotsStore.setState({ state: { ...answer, bots: [...BOTS, bot("solo", "Solo")], rooms } });
			await act(async () => useBotDialogs.setState({ dialog: { kind: "group", room: id } }));
		};
		const crew = room({ members: ["ada", "rex"] });
		const other = room({ id: "r2", name: "Other", members: ["mina"] });
		await draw(<BotDialogs />);
		await show([crew, other]);
		expect(offered()).toEqual(["solo"]);
		await show([crew, other], "r1");
		expect(offered()).toEqual(["ada", "rex", "solo"]);
		// One taken out can be put back before saving.
		await pick("rex", false);
		expect(offered()).toEqual(["ada", "rex", "solo"]);
		// In two groups from before: each still lists it.
		await show([crew, room({ id: "r2", members: ["ada", "mina"] })], "r2");
		expect(offered()).toEqual(["ada", "mina", "solo"]);
		await show([crew, room({ id: "r2", members: ["mina", "solo"] })]);
		expect(offered()).toEqual([]);
		expect($("[data-bot-group-none]")?.textContent).toBe("Every bot is already in a group.");
		expect($("[data-bot-group-none]")?.className).toContain("sm:col-span-2");
	});

	it("saves the leader it shows when the one before is not listed", async () => {
		answer = { ...answer, rooms: [room({ members: ["gone", "rex", "mina"], replyMode: "bot:gone" })] };
		useBotsStore.setState({ state: answer });
		await draw(<BotDialogs />);
		await act(async () => useBotDialogs.setState({ dialog: { kind: "group", room: "r1" } }));
		expect(leader()).toBe("Rex first");
		await act(async () => handlers($("[data-bot-group-dialog]")).onSubmit({ preventDefault() {} }));
		expect(command.mock.calls[0][0]).toMatchObject({ action: "roomUpdate", replyMode: "bot:rex" });
	});

	it("hands the lead on when the leader is taken out", async () => {
		await draw(<BotDialogs />);
		await act(async () => useBotDialogs.setState({ dialog: { kind: "group", room: "r1" } }));
		await pick("ada", false);
		await act(async () => handlers($("[data-bot-group-dialog]")).onSubmit({ preventDefault() {} }));
		expect(command.mock.calls[0][0]).toMatchObject({
			action: "roomUpdate",
			id: "r1",
			bots: ["rex", "mina"],
			replyMode: "bot:rex",
		});
	});

	it("keeps the newest post on the group's sidebar row while a member answers, and opens its room", async () => {
		const busy = room({ messages: [post(1, "owner", "go", [turn("mina", "asked")])] });
		useBotsStore.setState({ state: { ...answer, rooms: [busy] } });
		await draw(<SidebarBotGroups entries={[]} member={() => null} rooms={[busy]} />);
		const row = $('[data-bot-group-row="r1"]');
		expect($("[data-bot-groups]")?.textContent).toContain("You: go");
		expect($("[data-bot-groups]")?.textContent).not.toContain("answering");
		const next = { ...busy, lastSeq: 2, messages: [...busy.messages, post(2, "owner", "one more")] };
		await act(async () => useBotsStore.setState({ state: { ...answer, rooms: [next] } }));
		expect($('[data-bot-group="r1"]')?.textContent).toContain("You: one more");
		await click(row);
		expect(useUiStore.getState()).toMatchObject({ destination: "tab", pageTab: pageTabId("room", "r1") });
	});
});
