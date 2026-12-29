import { parseHTML } from "linkedom";
import { act, useState } from "react";
import type { Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Bot, Room } from "../../../../shared/bots";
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
const { createDomRoot, mountWithI18n } = await import("../../../test-support/dom-fixture");
const { useBotsStore, resetBotsForTest } = await import("../../../stores/bots");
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
	Reflect.set(window, "omp", { bots: { command } });
	useBotsStore.setState({ state, live: true });
});
afterEach(() => {
	act(() => root.unmount());
	container.remove();
	resetBotsForTest();
	expect(command).not.toHaveBeenCalled();
	vi.clearAllMocks();
});

it("does not expose a move when creating or editing without transfer support", async () => {
	await show();
	expect(button("Move group…")).toBeUndefined();
	await show(room.id);
	expect(button("Move group…")).toBeUndefined();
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
	await mountWithI18n(root, <Plan />);
	await change("[data-transfer-target]", "studio");
	expect(get("[data-match=d]")).toBeNull();
	expect(get("[data-match=a]")?.textContent).toContain("River · f");
	await change("[data-match=a]", "map:e");
	await change("[data-match=b]", "map:e");
	await change("[data-match=c]", "map:g");
	expect(get("[role=alert]")?.textContent).toContain("different bot");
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
		kept: ["Posts", "Memory"],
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
