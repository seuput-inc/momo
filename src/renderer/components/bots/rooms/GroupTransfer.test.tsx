import { parseHTML } from "linkedom";
import { act, useState } from "react";
import type { Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Bot, ItemsV2Change, Room } from "../../../../shared/bots";
import type { Draft } from "./TransferPlan";

const { document, window, Event, CustomEvent, HTMLElement, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, {
	document,
	window,
	Event,
	CustomEvent,
	HTMLElement,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
	requestAnimationFrame: (cb: () => void) => setTimeout(cb, 0),
	cancelAnimationFrame: clearTimeout,
});
const { createRoot } = await import("react-dom/client");
const { loadLocale, setLanguageOverride } = await import("../../../lib/i18n");
const { createDomRoot, mountWithI18n } = await import("../../../test-support/dom-fixture");
const { ensureBots, reloadBotFeeds, useBotsStore, resetBotsForTest } = await import("../../../stores/bots");
const { GroupDialog } = await import("./GroupDialog");

const createdAt = "2026-12-01T00:00:00Z";
const bot = (id: string, name: string, device?: string, paused = false): Bot => ({
	id,
	name,
	device,
	paused,
	createdAt,
	folder: `/bots/${id}`,
	home: "",
	model: null,
	autoApprove: false,
	reach: [],
	staleDays: null,
	sessions: [],
});
const room: Room = {
	id: "crew",
	name: "Crew",
	members: ["a", "b", "c", "d"],
	replyMode: "bot:a",
	createdAt,
	messages: [],
	lastSeq: 5,
	seen: {},
	threads: {},
};
const target = [
	bot("d", "Sky", "studio"),
	bot("e", "River", "studio"),
	bot("f", "River", "studio"),
	bot("g", "Cloud", "studio", true),
];
const bots = [bot("a", "River"), bot("b", "Forest"), bot("c", "Cloud", undefined, true), ...target];
const other: Room = { ...room, id: "held", name: "On hold", device: "studio", members: ["e", "g"] };
const state = {
	bots,
	items: [],
	rooms: [room, other],
	remote: [{ device: "studio", name: "Studio", online: true, bots: target, items: [] }],
};
const close = vi.fn();
const command = vi.fn();
let root: Root;
let container: HTMLElement;
const show = (edit?: string) => mountWithI18n(root, <GroupDialog edit={edit} onClose={close} />);
const get = (selector: string) => document.querySelector(selector);
const button = (label: string) => [...document.querySelectorAll("button")].find(el => el.textContent?.trim() === label);
async function click(label: string) {
	const el = button(label);
	if (!el) throw Error(`Missing button ${label}`);
	await act(async () => {
		el.dispatchEvent(new Event("click", { bubbles: true, cancelable: true }) as never);
	});
}

beforeEach(() => {
	({ root, container } = createDomRoot(document, createRoot));
	document.documentElement.dataset.platform = "win32";
	command.mockReset();
	Reflect.set(window, "omp", { bots: { command } });
	useBotsStore.setState({ state, live: true, hostLive: () => true });
});
afterEach(() => {
	act(() => root.unmount());
	setLanguageOverride(null);
	container.remove();
	resetBotsForTest();
	expect(command.mock.calls.every(([req]) => req.action === "roomTransfer")).toBe(true);
	vi.clearAllMocks();
});

it("does not expose a move when creating or editing without transfer support", async () => {
	await show();
	expect(button("Move group…")).toBeUndefined();
	expect(button("Move history")).toBeUndefined();
	await show(room.id);
	expect(button("Move group…")).toBeUndefined();
	expect(button("Move history")).toBeUndefined();
	expect(get("[data-bot-group-dialog]")).toBeTruthy();
});

it("never infers a match by name or drops a missing source, and retains a member already at the destination", async () => {
	const { matchMembers } = await import("./TransferMembers");
	const blank = matchMembers(room, "studio", new Map(), bots, state.rooms);
	expect(blank.map(row => row.next?.id)).toEqual([undefined, undefined, undefined, "d"]);
	const picks = new Map([
		["a", "map:e"],
		["b", "keep"],
		["c", "map:g"],
		["d", "map:f"],
	]);
	const rows = matchMembers(room, "studio", picks, bots, state.rooms);
	expect(rows.map(row => row.next?.id)).toEqual(["e", "b", "g", "d"]);
	expect(rows.map(row => row.conflict?.id)).toEqual(["held", undefined, "held", undefined]);
	expect(rows[1].remote).toBe(true);
	expect(rows[2].next?.paused).toBe(true);
	const missing = matchMembers(room, "studio", picks, bots.slice(1), state.rooms);
	expect(missing).toHaveLength(4);
	expect(missing[0].next).toBeUndefined();
});

async function change(selector: string, value: string) {
	const el = get(selector);
	const key = Object.keys(el ?? {}).find(k => k.startsWith("__reactProps$"));
	if (!el || !key) throw Error(selector);
	await act(async () => Reflect.get(el, key).onChange({ target: { value } }));
}

const { TransferPlan } = await import("./TransferPlan");

const preview = vi.fn();
function Plan() {
	const [draft, set] = useState<Draft>({
		device: "",
		choices: new Map(),
		leader: "",
	});
	return (
		<TransferPlan
			room={room}
			devices={[
				{ value: "studio", label: "Studio" },
				{ value: "offline", label: "Away", disabled: true },
			]}
			deviceName={id => id ?? "Desk"}
			draft={draft}
			change={set}
			busy={false}
			onPreview={preview}
			onBack={close}
			onClose={close}
		/>
	);
}

it("requires distinct bots and a destination leader, and forgets both on device change", async () => {
	const leaderOptions = () =>
		[...document.querySelectorAll("[data-transfer-leader] option")].map(option => option.getAttribute("value"));
	await mountWithI18n(root, <Plan />);
	await change("[data-transfer-target]", "studio");
	expect(get("[data-match=d]")).toBeNull();
	expect(get("[data-match=a]")?.textContent).toContain("River · f");
	await change("[data-match=a]", "map:e");
	await change("[data-match=b]", "map:f");
	expect(leaderOptions()).toEqual(["", "e", "f", "d"]);
	await change("[data-match=b]", "map:e");
	await change("[data-match=c]", "map:g");
	expect(get("[role=alert]")?.textContent).toContain("different bot");
	expect(get("[data-transfer-leader]")?.hasAttribute("disabled")).toBe(true);
	expect(leaderOptions()).toEqual(["", "e", "d"]);
	expect(button("Preview move")?.hasAttribute("disabled")).toBe(true);
	await change("[data-match=b]", "keep");
	expect(document.body.textContent).toContain("On hold");
	expect(document.body.textContent).toContain("Remote");
	expect(get("[data-transfer-leader]")?.textContent).not.toMatch(/Cloud|Forest/);
	await change("[data-transfer-leader]", "e");
	await click("Preview move");
	expect(preview).toHaveBeenCalledOnce();
	await change("[data-transfer-target]", "offline");
	expect(get("[data-transfer-leader]")).toBeNull();
	await change("[data-transfer-target]", "studio");
	expect(button("Preview move")?.hasAttribute("disabled")).toBe(true);
	expect(document.body.textContent).not.toContain("On hold");
});

async function checked(i: number, value: boolean) {
	const el = document.querySelectorAll("input[type=checkbox]")[i];
	const key = Object.keys(el ?? {}).find(k => k.startsWith("__reactProps$"));
	if (!el || !key) throw Error("Missing agreement");
	await act(async () => Reflect.get(el, key).onChange({ target: { checked: value } }));
}

it("keeps the move unavailable until every membership change has separate consent", async () => {
	const { TransferReview } = await import("./TransferReview");
	const { matchMembers } = await import("./TransferMembers");
	const rows = matchMembers(
		room,
		"studio",
		new Map([
			["a", "map:e"],
			["b", "keep"],
			["c", "map:g"],
		]),
		bots,
		state.rooms,
	);
	const confirm = vi.fn();
	const props = {
		room,
		rows,
		target: "studio",
		leader: "e",
		deviceName: (id?: string) => id ?? "Desk",
		warnings: [],
		online: true,
		onClose: close,
		onBack: close,
		onConfirm: confirm,
	};
	await mountWithI18n(root, <TransferReview {...props} blockers={["Target offline"]} />);
	expect(get("input[type=checkbox]")).toBeNull();
	expect(button("Move group")).toBeUndefined();
	expect(document.body.textContent).toContain("Target offline");
	await mountWithI18n(root, <TransferReview key="new" {...props} blockers={[]} />);
	expect(document.querySelectorAll("input[type=checkbox]")).toHaveLength(3);
	await checked(2, true);
	await checked(0, true);
	expect(button("Move group")?.hasAttribute("disabled")).toBe(true);
	await checked(1, true);
	await checked(0, false);
	expect(button("Move group")?.hasAttribute("disabled")).toBe(true);
	await checked(0, true);
	expect(confirm).not.toHaveBeenCalled();
	await click("Move group");
	expect(confirm).toHaveBeenCalledOnce();
});

it("keeps a status check read-only and requires fresh consent after checking", async () => {
	const { TransferStatus } = await import("./TransferStatus");
	const check = vi.fn(),
		recover = vi.fn();
	const props = { name: "Crew", busy: false, onCheck: check, onClose: close };
	await mountWithI18n(root, <TransferStatus {...props} error="Lost connection" />);
	expect(button("Resume move")).toBeUndefined();
	await click("Check status");
	expect(check).toHaveBeenCalledOnce();
	await mountWithI18n(root, <TransferStatus {...props} stage="Waiting for recovery" onRecover={recover} />);
	await checked(0, true);
	await click("Check status");
	expect(button("Resume move")?.hasAttribute("disabled")).toBe(true);
	expect(recover).not.toHaveBeenCalled();
	await checked(0, true);
	await click("Resume move");
	expect(recover).toHaveBeenCalledOnce();
	expect(button("Resume move")?.hasAttribute("disabled")).toBe(true);
});

const expected = {
	id: "crew",
	target: "studio",
	leader: "e",
	mapping: { a: "e", b: "b", c: "g", d: "d" },
	roles: {},
	paused: ["c", "g"],
	release: ["held"],
};
const saved = { ...expected, name: room.name, token: "one" };
const reply = (phase: string, token = "one", blockers: string[] = []) => ({
	roomTransfer: { phase, token, blockers, warnings: [] },
});
async function start() {
	command.mockResolvedValueOnce({ roomTransfers: [] });
	await show(room.id);
	await click("Move group…");
	await change("[data-transfer-target]", "studio");
	await change("[data-match=a]", "map:e");
	await change("[data-match=b]", "keep");
	await change("[data-match=c]", "map:g");
	await change("[data-transfer-leader]", "e");
}
async function approve() {
	await checked(0, true);
	await checked(1, true);
	await checked(2, true);
	await click("Move group");
}
it("omits a deleted id only when the local group roster no longer lists it", async () => {
	const roster = bots.filter(bot => room.members.includes(bot.id));
	const legacy = { ...room, members: ["gone", ...room.members], roster };
	useBotsStore.setState({ state: { ...state, rooms: [legacy, other] } });
	await start();
	expect(get("[data-match=gone]")).toBeNull();
	expect(button("Preview move")?.hasAttribute("disabled")).toBe(false);
	command.mockResolvedValueOnce(reply("preview"));
	await click("Preview move");
	expect(command.mock.calls[1][0]).toEqual({ action: "roomTransfer", step: "preview", ...expected });
	const away = { id: "gone", name: "Courier", device: "away" };
	await act(async () =>
		useBotsStore.setState({ state: { ...state, rooms: [{ ...legacy, roster: [...roster, away] }, other] } }),
	);
	expect(get("[data-match=gone]")?.hasAttribute("disabled")).toBe(true);
	expect(button("Preview move")?.hasAttribute("disabled")).toBe(true);
	expect(button("Move group")).toBeUndefined();
});

it("keeps a cached offline member in the plan and requires the host to return", async () => {
	const away = bot("b", "Forest", "away");
	const remote = { device: "away", name: "Laptop", online: false, bots: [away], items: [] };
	const cached = {
		...state,
		bots: bots.map(b => (b.id === away.id ? away : b)),
		remote: [...state.remote, remote],
	};
	useBotsStore.setState({ state: cached });
	await start();
	expect(button("Preview move")?.hasAttribute("disabled")).toBe(true);
	expect(get("[data-match=b]")).toBeTruthy();
	expect(command).toHaveBeenCalledOnce();
});

it("commits just the exact preview once and keeps the result when the source disappears", async () => {
	await start();
	command.mockResolvedValueOnce(reply("preview"));
	await click("Preview move");
	expect(command.mock.calls[1][0]).toEqual({ action: "roomTransfer", step: "preview", ...expected });
	expect(command).toHaveBeenCalledTimes(2);
	let finish: (value: unknown) => void = () => {};
	command.mockImplementationOnce(
		() =>
			new Promise(resolve => {
				finish = resolve;
			}),
	);
	await approve();
	expect(command.mock.calls[2][0]).toEqual({ action: "roomTransfer", step: "commit", token: "one", ...expected });
	expect(document.body.textContent).toContain("Moving group");
	expect(button("Move group")).toBeUndefined();
	await act(async () => useBotsStore.setState({ state: { ...state, rooms: [] } }));
	await act(async () => finish(reply("moved")));
	expect(document.body.textContent).toContain("now on Studio");
	expect(command).toHaveBeenCalledTimes(3);
});

it("does not expose native actions on web, for a paired room or after access refusal", async () => {
	Reflect.set(window, "history", { pushState: vi.fn(), back: vi.fn() });
	document.documentElement.dataset.platform = "web";
	await show(room.id);
	expect(button("Move group…")).toBeUndefined();
	expect(button("Move history")).toBeUndefined();
	document.documentElement.dataset.platform = "darwin";
	await show("studio\0held");
	expect(command).not.toHaveBeenCalled();
	command.mockRejectedValueOnce(Error("Denied"));
	await show(room.id);
	expect(command).toHaveBeenCalledExactlyOnceWith({ action: "roomTransfer", step: "status" });
	expect(button("Move group…")).toBeUndefined();
	expect(button("Move history")).toBeUndefined();
});
it("blocks a missing preview token, shows conflicts, and requires a fresh preview after failure", async () => {
	await start();
	command.mockResolvedValueOnce(reply("preview", ""));
	await click("Preview move");
	expect(button("Move group")).toBeUndefined();
	await click("Back");
	command.mockResolvedValueOnce(reply("preview", "", ["Same group"]));
	await click("Preview move");
	expect(document.body.textContent).toContain("Same group");
	expect(button("Move group")).toBeUndefined();
	await click("Back");
	command.mockResolvedValueOnce(reply("preview"));
	await click("Preview move");
	command.mockRejectedValueOnce(Error("Disconnected"));
	await approve();
	expect(button("Resume move")).toBeUndefined();
	command.mockResolvedValueOnce({ roomTransfers: [saved] });
	await click("Check status");
	expect(button("Resume move")?.hasAttribute("disabled")).toBe(true);
	command.mockResolvedValueOnce(reply("moved"));
	await checked(0, true);
	await click("Resume move");
	expect(command.mock.calls.at(-1)?.[0]).toEqual({
		action: "roomTransfer",
		step: "resume",
		token: "one",
		...expected,
	});
	expect(document.body.textContent).toContain("now on Studio");
});
it("can find a parked group from New group after restart, abort explicitly and respect a previously activated target", async () => {
	command.mockResolvedValueOnce({ roomTransfers: [saved] });
	useBotsStore.setState({ state: { ...state, rooms: [] } });
	await show();
	await click("Recover move");
	await checked(0, true);
	await change("[data-recovery-step]", "abort");
	expect(button("Restore original")?.hasAttribute("disabled")).toBe(true);
	await checked(0, true);
	command.mockResolvedValueOnce(reply("moved"));
	await click("Restore original");
	expect(command.mock.calls.at(-1)?.[0]).toEqual({ action: "roomTransfer", step: "abort", token: "one", ...expected });
	expect(document.body.textContent).toContain("now on Studio");
});
it("hands off a role without collapsing existing identities or changing a paused bot", async () => {
	await start();
	await change("[data-match=a]", "map:d");
	await change("[data-transfer-leader]", "d");
	command.mockResolvedValueOnce(reply("preview"));
	await click("Preview move");
	expect(command.mock.calls.at(-1)?.[0]).toMatchObject({
		step: "preview",
		roles: { a: "d" },
		mapping: { a: "a", d: "d" },
		leader: "d",
		paused: ["c", "g"],
	});
	expect(document.body.textContent).toContain("Both histories stay");
});

it("never presents a mismatched reply or empty status as a successful move", async () => {
	await start();
	command.mockResolvedValueOnce(reply("preview"));
	await click("Preview move");
	command.mockResolvedValueOnce(reply("moved", "another"));
	await approve();
	expect(document.body.textContent).not.toContain("now on Studio");
	command.mockResolvedValueOnce({ roomTransfers: [] });
	await click("Check status");
	expect(document.body.textContent).toContain("No pending move");
	expect(button("Resume move")).toBeUndefined();
});

it("drops consent when the target disconnects and never automatically resumes a pending attempt", async () => {
	await start();
	command.mockResolvedValueOnce(reply("preview"));
	await click("Preview move");
	for (const index of [0, 1, 2]) await checked(index, true);
	await act(async () =>
		useBotsStore.setState({ state: { ...state, remote: [{ ...state.remote[0], online: false }] } }),
	);
	expect(button("Move group")).toBeUndefined();
	await act(async () => useBotsStore.setState({ state }));
	expect(button("Move group")).toBeUndefined();
	expect(document.body.textContent).toContain("Preview the move again");
	command.mockResolvedValueOnce(reply("preview", "fresh"));
	await click("Preview move");
	expect(button("Move group")?.hasAttribute("disabled")).toBe(true);
	command.mockResolvedValueOnce(reply("pending", "fresh"));
	await approve();
	expect(command).toHaveBeenCalledTimes(4);
	expect(command.mock.calls[3][0]).toMatchObject({ step: "commit", token: "fresh" });
	expect(button("Resume move")?.hasAttribute("disabled")).toBe(true);
	await change("[data-recovery-step]", "abort");
	await checked(0, true);
	command.mockResolvedValueOnce(reply("aborted", "fresh"));
	await click("Restore original");
	expect(document.body.textContent).toContain("original computer owns");
});

it("will not offer recovery for malformed or unsupported status data", async () => {
	command.mockResolvedValueOnce({ roomTransfers: [{ ...saved, paused: "unknown" }] });
	await show(room.id);
	expect(button("Recover move")).toBeUndefined();
	expect(button("Move group…")).toBeUndefined();
	expect(button("Move history")).toBeUndefined();
});

it("blocks mismatched pause states before preview", async () => {
	await start();
	await change("[data-match=c]", "map:f");
	expect(document.body.textContent).toContain("Match paused members");
	expect(button("Preview move")?.hasAttribute("disabled")).toBe(true);
});

it("keeps twelve histories distinct when five same-name pairs hand off only their roles", async () => {
	const labels = ["Sky", "Wind", "Rain", "Sun", "Snow"];
	const original = labels.map((name, i) => bot(`a${i}`, name, undefined, i === 4));
	const paired = labels.map((name, i) => bot(`b${i}`, name, "studio", i === 4));
	const destination = [...paired, bot("fixed", "Cloud", "studio")];
	const all = [...original, bot("desk", "Forest"), ...destination];
	const members = all.map(b => b.id);
	useBotsStore.setState({
		state: {
			...state,
			bots: all,
			rooms: [{ ...room, members, replyMode: "bot:a0" }],
			remote: [{ ...state.remote[0], bots: destination }],
		},
	});
	command.mockResolvedValueOnce({ roomTransfers: [] });
	await show(room.id);
	await click("Move group…");
	await change("[data-transfer-target]", "studio");
	expect(document.querySelectorAll("[data-match]")).toHaveLength(6);
	for (const [i, b] of original.entries()) await change(`[data-match=${b.id}]`, `map:${paired[i].id}`);
	await change("[data-match=desk]", "keep");
	await change("[data-transfer-leader]", "b0");
	command.mockResolvedValueOnce(reply("preview"));
	await click("Preview move");
	const request = {
		id: room.id,
		target: "studio",
		leader: "b0",
		mapping: Object.fromEntries(members.map(id => [id, id])),
		roles: Object.fromEntries(original.map((b, i) => [b.id, paired[i].id])),
		release: [],
		paused: ["a4", "b4"],
	};
	expect(command.mock.calls[1][0]).toEqual({ action: "roomTransfer", step: "preview", ...request });
	expect(document.body.textContent).toContain("12 separate histories · 7 members");
	expect(document.querySelectorAll("input[type=checkbox]")).toHaveLength(1);
	await checked(0, true);
	command.mockResolvedValueOnce(reply("pending"));
	await click("Move group");
	expect(command.mock.calls[2][0]).toEqual({ action: "roomTransfer", step: "commit", token: "one", ...request });
	expect(command).toHaveBeenCalledTimes(3);
});

it("blocks unknown pause states and revokes approval if a paused bot changes during review", async () => {
	const missing = bots.map(b => ({ ...b }));
	for (const bot of missing) if (["c", "g"].includes(bot.id)) Reflect.deleteProperty(bot, "paused");
	useBotsStore.setState({ state: { ...state, bots: missing } });
	await start();
	expect(button("Preview move")?.hasAttribute("disabled")).toBe(true);
	expect(document.body.textContent).toContain("Check the pause status");
	await act(async () => useBotsStore.setState({ state }));
	command.mockResolvedValueOnce(reply("preview"));
	await click("Preview move");
	for (const i of [0, 1, 2]) await checked(i, true);
	await act(async () =>
		useBotsStore.setState({ state: { ...state, bots: bots.map(b => (b.id === "g" ? { ...b, paused: false } : b)) } }),
	);
	expect(button("Move group")).toBeUndefined();
	await act(async () => useBotsStore.setState({ state }));
	expect(button("Move group")).toBeUndefined();
	expect(document.body.textContent).toContain("Preview the move again");
	expect(command).toHaveBeenCalledTimes(2);
	command.mockResolvedValueOnce(reply("preview", "new"));
	await click("Preview move");
	expect(button("Move group")?.hasAttribute("disabled")).toBe(true);
});

async function press(selector: string) {
	const el = get(selector);
	if (!el) throw Error(selector);
	await act(async () => {
		el.dispatchEvent(new Event("click", { bubbles: true, cancelable: true }) as never);
	});
}
it("only reads the owner's board, chats and questions on request, with no active media, links or replies", async () => {
	await import("./GroupArchive");
	const { preloadMarkdownPipeline } = await import("../../../lib/markdown");
	await preloadMarkdownPipeline();
	command.mockResolvedValueOnce({ roomTransfers: [] });
	await show(room.id);
	expect(command).toHaveBeenCalledTimes(1);
	command.mockRejectedValueOnce(Error("Offline"));
	await click("Move history");
	expect(document.body.textContent).toContain("Offline");
	const hidden = "private metadata";
	const roomArchive = {
		source: "studio",
		mapping: { e: "a" },
		boards: [
			{
				sourceBot: "e",
				targetBot: "a",
				paused: false,
				items: [
					{ sourceItem: "omitted", number: 1, title: "Abandoned draft", status: "canceled", events: [] },
					{
						sourceItem: "one",
						number: 2,
						title: "Old item",
						description: "[Read](https://example.invalid) ![Cover](https://example.invalid/banner.png)",
						doneMeans: "Reviewed",
						status: "done",
						handoff: "reviewWait",
						links: [{ title: "Original ticket", url: hidden }],
						events: [{ text: "Transfer note", raw: hidden }, { text: null }],
					},
				],
				chats: [
					{
						kind: "home",
						messages: [
							{ role: "user", text: "Remember this", at: null },
							{ role: "assistant", text: "Saved message", at: null },
						],
					},
				],
			},
		],
		questions: [{ title: "Decision", question: "Continue?", answer: "Later", sourceBot: "e", raw: hidden }],
	};
	command.mockResolvedValueOnce({ roomArchive });
	await click("Retry");
	expect(document.body.textContent).toContain("Old item");
	expect(document.body.textContent).not.toContain("Abandoned draft");
	await press("button[aria-expanded=false]");
	expect(document.body.textContent).toContain("Transfer note");
	expect(document.body.textContent).toContain("Original ticket");
	expect(document.body.textContent).toContain("Reviewed");
	expect(document.body.textContent).toContain("Read");
	expect(document.body.textContent).not.toContain(hidden);
	expect(get("a,img,video,audio")).toBeNull();
	await press("[data-tab-id=chats]");
	await press("button[aria-expanded=false]");
	expect(document.body.textContent).toContain("Saved message");
	await press("[data-tab-id=questions]");
	expect(document.body.textContent).toContain("Continue?");
	expect(document.body.textContent).toContain("Later");
	expect(document.body.textContent).not.toContain(hidden);
	expect(get("textarea,input,[contenteditable=true]")).toBeNull();
	await click("Back");
	expect(button("Move history")).toBeTruthy();
	const read = { action: "roomTransfer", step: "archive", id: room.id };
	expect(command.mock.calls.map(([req]) => req)).toEqual([{ action: "roomTransfer", step: "status" }, read, read]);
});

it("does not resume with an unconfirmed required pause, but leaves explicit rollback available", async () => {
	command.mockResolvedValueOnce({ roomTransfers: [saved] });
	useBotsStore.setState({ state: { ...state, rooms: [], bots: bots.filter(b => b.id !== "g") } });
	await show();
	await click("Recover move");
	expect(document.body.textContent).toContain("Check the pause status");
	expect(button("Resume move")?.hasAttribute("disabled")).toBe(true);
	await change("[data-recovery-step]", "abort");
	expect(button("Restore original")?.hasAttribute("disabled")).toBe(true);
	await checked(0, true);
	expect(button("Restore original")?.hasAttribute("disabled")).toBe(false);
	expect(command).toHaveBeenCalledTimes(1);
});

it("distinguishes an empty archive from an unsupported projection", async () => {
	await import("./GroupArchive");
	command.mockResolvedValueOnce({ roomTransfers: [] });
	await show(room.id);
	command.mockResolvedValueOnce({ roomArchive: { source: "studio", boards: {}, questions: [] } });
	await click("Move history");
	expect(button("Retry")).toBeTruthy();
	command.mockResolvedValueOnce({});
	await click("Retry");
	expect(document.body.textContent).toContain("No move history for this group");
	expect(button("Retry")).toBeUndefined();
});

it.each(["remote", "phone", "web"])("makes no transfer requests while editing on %s", async surface => {
	const web = await import("../../../web/runtime");
	Reflect.set(window, "history", { pushState: vi.fn(), back: vi.fn() });
	const dataset = document.documentElement.dataset;
	if (surface === "phone") {
		dataset.platform = "web";
		dataset.shell = "phone";
	}
	if (surface === "web") web.setWebRuntime({ grants: () => [] } as unknown as Parameters<typeof web.setWebRuntime>[0]);
	try {
		await show(surface === "remote" ? "studio\0held" : room.id);
		expect(get("[data-bot-group-dialog]")).toBeTruthy();
		expect(button("Save")).toBeTruthy();
		expect(button("Move group…")).toBeUndefined();
		expect(button("Recover move")).toBeUndefined();
		expect(button("Move history")).toBeUndefined();
		expect(command).not.toHaveBeenCalled();
	} finally {
		delete dataset.shell;
		web.setWebRuntime(null as never);
	}
});

it("rejects a cached target roster and discards the token when a destination group changes", async () => {
	await start();
	await act(async () => useBotsStore.setState({ hostLive: () => false }));
	expect(button("Preview move")?.hasAttribute("disabled")).toBe(true);
	expect(command).toHaveBeenCalledTimes(1);
	await act(async () => useBotsStore.setState({ hostLive: () => true }));
	command.mockResolvedValueOnce(reply("preview"));
	await click("Preview move");
	for (const i of [0, 1, 2]) await checked(i, true);
	await act(async () => useBotsStore.setState({ state: { ...state, rooms: [room, { ...other, id: "new-owner" }] } }));
	expect(button("Move group")).toBeUndefined();
	expect(document.body.textContent).toContain("new-owner");
	expect(command).toHaveBeenCalledTimes(2);
});

it("allows only a status check when the local group disappears before commit", async () => {
	await start();
	command.mockResolvedValueOnce(reply("preview"));
	await click("Preview move");
	await act(async () => useBotsStore.setState({ state: { ...state, rooms: [{ ...room, device: "studio" }] } }));
	expect(button("Move group")).toBeUndefined();
	expect(get("[data-bot-group-dialog]")).toBeNull();
	command.mockResolvedValueOnce({ roomTransfers: [saved] });
	await click("Check status");
	expect(command.mock.calls.map(([req]) => req.step)).toEqual(["status", "preview", "status"]);
	expect(button("Resume move")?.hasAttribute("disabled")).toBe(true);
});

it("ignores a late preview after the original room disappears and the same id returns", async () => {
	await start();
	let finish: (result: unknown) => void = () => {};
	command.mockImplementationOnce(
		() =>
			new Promise(resolve => {
				finish = resolve;
			}),
	);
	await click("Preview move");
	await act(async () => useBotsStore.setState({ state: { ...state, rooms: [] } }));
	expect(command).toHaveBeenCalledTimes(2);
	// A new local room at this key gets its own read-only availability probe.
	command.mockResolvedValueOnce({ roomTransfers: [] });
	await act(async () => useBotsStore.setState({ state }));
	await act(async () => finish(reply("preview")));
	expect(button("Move group")).toBeUndefined();
	expect(button("Check status")).toBeTruthy();
	expect(command.mock.calls.map(([req]) => req.step)).toEqual(["status", "preview", "status"]);
});

it("previews same-ID ownership and shows separate Home, group and inaccessible chats without enabling commit", async () => {
	await start();
	await change("[data-match=a]", "move");
	expect(button("Preview move")?.hasAttribute("disabled")).toBe(true);
	await change("[data-match=c]", "move");
	await change("[data-transfer-leader]", "a");
	const chat = { key: "first", kind: "home", provider: "antigravity", open: false, unavailable: false };
	command.mockResolvedValueOnce({
		roomTransfer: {
			...reply("preview", "", ["Cloud · Cannot verify"]).roomTransfer,
			conversations: [
				{
					bot: "a",
					name: "River",
					chats: [chat, { ...chat, key: "second", kind: "room", provider: "claude_code" }],
				},
				{
					bot: "c",
					name: "Cloud",
					chats: [{ ...chat, key: "third", kind: "other", open: true, unavailable: true }],
				},
			],
		},
	});
	await click("Preview move");
	expect(command.mock.calls[1][0]).toEqual({
		action: "roomTransfer",
		step: "preview",
		id: "crew",
		target: "studio",
		leader: "a",
		moveBots: ["a", "c"],
		mapping: { a: "a", b: "b", c: "c", d: "d" },
		roles: {},
		paused: ["c"],
		release: [],
		projects: {},
	});
	expect(document.body.textContent).toContain("Home · Antigravity");
	expect(document.body.textContent).toContain("Group · Claude Code");
	expect(document.body.textContent).toContain("Open · Unable to verify");
	expect(document.body.textContent).toContain("Unable to verify the Home conversation.");
	expect(button("Move group")).toBeUndefined();
});

it("keeps project choices and the moving IDs for the exact reviewed plan", async () => {
	await start();
	await change("[data-match=a]", "move");
	await change("[data-match=c]", "move");
	await change("[data-transfer-leader]", "a");
	const source = "C:/fixture/idle";
	const rows = ["a", "c"].map(bot => ({
		bot,
		name: bot,
		chats: [{ kind: "home", provider: "claude_code", open: false, unavailable: false, key: bot }],
	}));
	const answer = (blocked: boolean) => ({
		roomTransfer: {
			...reply("preview", blocked ? "" : "fresh", blocked ? ["Verify project"] : []).roomTransfer,
			projects: [source],
			conversations: rows,
			schedules: [{ bot: "a", id: "fixture-schedule", nextMs: null }],
		},
	});
	command.mockResolvedValueOnce(answer(true));
	await click("Preview move");
	expect(document.body.textContent).toContain("fixture-schedule");
	await click("Back");
	await checked(0, true);
	command.mockResolvedValueOnce(answer(false));
	await click("Preview move");
	const plan = command.mock.calls.at(-1)?.[0];
	expect(plan.projects).toEqual({ [source]: null });
	await checked(0, true);
	command.mockResolvedValueOnce(reply("moved", "fresh"));
	await click("Move group");
	expect(command.mock.calls.at(-1)?.[0]).toEqual({ ...plan, step: "commit", token: "fresh" });
});

it("localizes each board blocker on the open preview without changing names, limits or unrelated errors", async () => {
	await start();
	await change("[data-match=a]", "move");
	await change("[data-match=c]", "move");
	await change("[data-transfer-leader]", "a");
	const issues = [
		"River: West: a board attachment is missing or unavailable.",
		"Cloud: a board attachment exceeds 10 MiB.",
		"River: West, Cloud: combined board attachments exceed 32 MiB.",
	];
	const other = "Cloud: a board attachment exceeds 5 MiB. More details.";
	command.mockResolvedValueOnce(reply("preview", "", [issues.join("\n"), other]));
	await click("Preview move");
	const output = () => get("[role=alert]")?.textContent;
	expect(output()).toContain([...issues, other].join("\n"));
	expect(button("Move group")).toBeUndefined();
	await loadLocale("ko");
	await act(async () => setLanguageOverride("ko"));
	expect(output()).toContain(
		[
			"River: West · 보드 첨부 파일이 없거나 열 수 없어요.",
			"Cloud · 보드 첨부 파일 하나의 크기가 10 MiB를 넘어요.",
			"River: West, Cloud · 보드 첨부 파일의 전체 크기가 32 MiB를 넘어요.",
			other,
		].join("\n"),
	);
	expect(button("그룹 이전")).toBeUndefined();
	expect(get("input[type=checkbox]")).toBeNull();
});

it("shows every blocked file and distinguishes unverified Home from a Home that was never created", async () => {
	await start();
	await change("[data-match=a]", "move");
	await change("[data-match=c]", "move");
	await change("[data-transfer-leader]", "a");
	const blockers = ["River · skills/one/tools.md · unsupported", "Cloud · skills/two/extra.txt · unsupported"];
	command.mockResolvedValueOnce({
		roomTransfer: {
			...reply("preview", "", blockers).roomTransfer,
			conversations: [
				{ bot: "a", name: "River", chats: [], homeReason: "unverified" },
				{ bot: "c", name: "Cloud", chats: [], homeReason: "notSet" },
			],
		},
	});
	await click("Preview move");
	for (const line of blockers) expect(document.body.textContent).toContain(line);
	expect(document.body.textContent).toContain("Unable to verify the Home conversation.");
	expect(document.body.textContent).toContain("No Home conversation yet");
	expect(button("Move group")).toBeUndefined();
});

it("recognizes a sealed paused member only on a verified same-ID move", async () => {
	const pending = {
		...saved,
		mapping: { a: "a", c: "c" },
		leader: "a",
		moveBots: ["a", "c"],
		paused: ["c"],
		release: [],
		sealed: true,
	};
	command.mockResolvedValueOnce({ roomTransfers: [pending] });
	useBotsStore.setState({ state: { ...state, rooms: [], bots: bots.filter(b => b.id !== "c") } });
	await show();
	await click("Recover move");
	expect(document.body.textContent).not.toContain("Check the pause status");
	await checked(0, true);
	expect(button("Resume move")?.hasAttribute("disabled")).toBe(false);
	expect(command).toHaveBeenCalledTimes(1);
});

it.each([
	{ homeReason: "notSet", recorded: false },
	{ homeReason: "notSet", recorded: true },
	{ homeReason: "unverified", recorded: true },
	{ homeReason: undefined, recorded: false },
])(
	"checks Home status $homeReason when recorded=$recorded and no Home chat was returned",
	async ({ homeReason, recorded }) => {
		if (recorded) {
			useBotsStore.setState({
				state: { ...state, bots: bots.map(b => (b.id === "a" ? { ...b, home: "existing" } : b)) },
			});
		}
		await start();
		await change("[data-match=a]", "move");
		await change("[data-match=c]", "move");
		await change("[data-transfer-leader]", "a");
		command.mockResolvedValueOnce({
			roomTransfer: {
				...reply("preview", "fresh").roomTransfer,
				conversations: [
					{ bot: "a", name: "River", chats: [], homeReason },
					{ bot: "c", name: "Cloud", chats: [], homeReason: "notSet" },
				],
			},
		});
		await click("Preview move");
		if (recorded || homeReason !== "notSet") {
			expect(button("Move group")).toBeUndefined();
			return;
		}
		expect(document.body.textContent).toContain("No Home conversation yet");
		await checked(0, true);
		command.mockResolvedValueOnce(reply("moved", "fresh"));
		await click("Move group");
		expect(command.mock.calls.at(-1)?.[0]).toMatchObject({ step: "commit", token: "fresh" });
	},
);

const approval = () => ({
	...saved,
	source: "local",
	mapping: { a: "a", b: "b", c: "c", d: "d" },
	leader: "a",
	paused: ["c"],
	release: [],
	moveBots: ["a", "b", "c"],
	projects: { "/project": "/new-project" },
	moving: bots.slice(0, 3).map(({ id, name }) => ({ id, name })),
	remoteMembers: [{ id: "d", name: "Sky", device: "studio" }],
	workers: [{ item: "task", number: 36, bot: "b", generation: 3, version: 5, review: false, device: null }],
	schedules: [{ bot: "a", id: "daily", nextMs: null }],
	warnings: ["Check model"],
	blockers: [],
	ready: true,
	expiresAt: Date.now() + 60_000,
});

async function ownerWindow() {
	await import("./TransferApproval");
	const { ApprovalGate } = await import("./room-transfer");
	const listeners = new Set<(change: ItemsV2Change) => void>();
	Reflect.set(window, "omp", {
		bots: {
			command,
			onItemsV2Changed: (listener: (change: ItemsV2Change) => void) => {
				listeners.add(listener);
				return () => listeners.delete(listener);
			},
		},
	});
	await mountWithI18n(root, <ApprovalGate />);
	return async (device: string | null) =>
		act(async () => {
			for (const notify of listeners) notify({ device, reseed: false });
		});
}

it("restores a pending move on reload and keeps it behind a bot dialog until the dialog closes", async () => {
	const { useBotDialogs } = await import("../bot-launch");
	useBotDialogs.getState().open({ kind: "new" });
	try {
		command.mockResolvedValueOnce({ roomApproval: { ...approval(), ready: false } });
		const notify = await ownerWindow();
		expect(command).toHaveBeenCalledExactlyOnceWith({ action: "roomTransfer", step: "approval" });
		expect(document.querySelector('[role="dialog"]')).toBeNull();
		command.mockResolvedValueOnce({ roomApproval: { ...approval(), token: "reviewed" } });
		await notify(null);
		expect(button("Approve move")).toBeUndefined();
		await act(async () => useBotDialogs.getState().close());
		expect(button("Approve move")).toBeTruthy();
	} finally {
		useBotDialogs.getState().close();
	}
});

it("recovers an apply missed before the local feed subscribed and after a push stream reset", async () => {
	command.mockResolvedValueOnce({});
	await ownerWindow();
	const seed = { protocol: 2, kind: "seed", version: "desk.1", open: [], counts: {}, bots: [] };
	Reflect.set(window.omp.bots, "itemsV2", async () => seed);
	command.mockResolvedValueOnce({ roomApproval: { ...approval(), ready: false } });
	await act(async () => ensureBots());
	expect(document.body.textContent).toContain("Crew");
	expect(button("Approve move")).toBeUndefined();
	command.mockResolvedValueOnce({ roomApproval: { ...approval(), token: "reviewed" } });
	await act(async () => reloadBotFeeds());
	command.mockResolvedValueOnce(reply("moved", "reviewed"));
	await click("Approve move");
	expect(command).toHaveBeenCalledWith({ action: "roomTransfer", step: "approve", token: "reviewed" });
});

it("retries an interrupted owner read without waiting for another push or a focus change", async () => {
	command.mockResolvedValueOnce({});
	const notify = await ownerWindow();
	vi.useFakeTimers();
	try {
		command.mockRejectedValueOnce(Error("Busy")).mockResolvedValueOnce({ roomApproval: approval() });
		await notify(null);
		expect(button("Approve move")).toBeUndefined();
		await act(async () => vi.advanceTimersByTimeAsync(1500));
		expect(button("Approve move")).toBeTruthy();
	} finally {
		vi.useRealTimers();
	}
});

it("shows the native owner exactly which bots and workers move and submits only the reviewed token once", async () => {
	command.mockResolvedValueOnce({});
	const notify = await ownerWindow();
	await notify("studio");
	expect(command).toHaveBeenCalledExactlyOnceWith({ action: "roomTransfer", step: "approval" });
	command.mockResolvedValueOnce({ roomApproval: approval() });
	await notify(null);
	const body = document.body.textContent;
	for (const word of ["Crew", "Studio", "Forest", "Sky", "Cloud", "#36", "daily", "Check model", "/new-project"])
		expect(body).toContain(word);
	const pending = Promise.withResolvers<ReturnType<typeof reply>>();
	command.mockReturnValueOnce(pending.promise);
	await click("Approve move");
	expect(command.mock.calls[2][0]).toEqual({ action: "roomTransfer", step: "approve", token: "one" });
	await notify(null);
	expect(command).toHaveBeenCalledTimes(3);
	await act(async () => pending.resolve(reply("moved")));
	expect(button("Approve move")).toBeUndefined();
});

it("does not approve an in-flight conversation and rechecks the final plan before a decision", async () => {
	command.mockResolvedValueOnce({});
	const notify = await ownerWindow();
	vi.useFakeTimers();
	try {
		command.mockResolvedValueOnce({ roomApproval: { ...approval(), ready: false } });
		await notify(null);
		expect(button("Approve move")).toBeUndefined();
		command.mockResolvedValueOnce({ roomApproval: { ...approval(), token: "final" } });
		await act(async () => {
			await vi.advanceTimersByTimeAsync(2000);
		});
		expect(button("Approve move")).toBeTruthy();
		command.mockResolvedValueOnce({});
		await click("Deny");
		expect(command.mock.calls[3][0]).toEqual({ action: "roomTransfer", step: "deny", token: "final" });
		expect(button("Approve move")).toBeUndefined();
	} finally {
		vi.useRealTimers();
	}
});

it("never shows an owner decision on the phone or sends a decision for blocked or expired plans", async () => {
	document.documentElement.dataset.platform = "web";
	await ownerWindow();
	expect(command).not.toHaveBeenCalled();
	await mountWithI18n(root, null);
	document.documentElement.dataset.platform = "darwin";
	command.mockResolvedValueOnce({ roomApproval: { ...approval(), blockers: ["Changed assignment"] } });
	const notify = await ownerWindow();
	expect(document.body.textContent).toContain("Changed assignment");
	expect(button("Approve move")).toBeUndefined();
	command.mockResolvedValueOnce({ roomApproval: { ...approval(), expiresAt: Date.now() - 1 } });
	await notify(null);
	expect(button("Approve move")).toBeUndefined();
	command.mockResolvedValueOnce({ roomApproval: { ...approval(), source: "studio" } });
	await notify(null);
	expect(button("Approve move")).toBeUndefined();
	expect(command.mock.calls.every(([input]) => input.step === "approval")).toBe(true);
});

it("discards an in-flight owner read when the owner denies and never presents an incomplete worker list", async () => {
	command.mockResolvedValueOnce({ roomApproval: approval() });
	const notify = await ownerWindow();
	const late = Promise.withResolvers<{ roomApproval: ReturnType<typeof approval> }>();
	command.mockReturnValueOnce(late.promise);
	await notify(null);
	command.mockResolvedValueOnce({});
	await click("Deny");
	await act(async () => late.resolve({ roomApproval: approval() }));
	expect(button("Approve move")).toBeUndefined();
	command.mockResolvedValueOnce({
		roomApproval: { ...approval(), workers: [{ ...approval().workers[0], bot: "d" }] },
	});
	await notify(null);
	expect(button("Approve move")).toBeUndefined();
});
