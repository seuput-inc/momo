import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Bot } from "../../../../shared/bots";
import { parseItemsV2Reply } from "../../../../shared/items-v2";

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Node, IS_REACT_ACT_ENVIRONMENT: true });
const { createRoot } = await import("react-dom/client");
const { createDomRoot, mountWithI18n } = await import("../../../test-support/dom-fixture");
const { useBotsStore, resetBotsForTest } = await import("../../../stores/bots");
const { showOnly } = await import("../items/item-store");
const { botPageKey } = await import("../bot-page");
const { RoomItems } = await import("./RoomItems");
const { useGroupWork } = await import("./room-faces");

const local: Bot = {
	id: "ada",
	name: "Ada",
	folder: "/bots/ada",
	home: "/s/ada",
	sessions: [],
	paused: false,
	model: null,
	autoApprove: false,
	reach: [],
	staleDays: null,
	createdAt: "2026-12-01T00:00:00Z",
};
const remote = { ...local, id: "rex", name: "Rex", home: "/s/rex", device: "studio" };
const bots = [local, remote];
const room = {
	id: "crew",
	name: "Crew",
	members: bots.map(b => b.id),
	roster: bots,
	replyMode: "all" as const,
	createdAt: "",
	messages: [],
	lastSeq: 0,
	seen: {},
	threads: {},
};
const { hostLive } = useBotsStore.getState();
let root: Root;
let container: HTMLElement;
const reads = vi.fn();
const show = () => mountWithI18n(root, <RoomItems active bots={bots} onOpen={vi.fn()} owner="crew" />);
const rows = () => [...container.querySelectorAll("[data-inspector-background-task]")];

const options = () => [...document.querySelectorAll<HTMLElement>('[role="menuitemcheckbox"]')];
const hints = () => options().map(option => option.lastElementChild?.textContent);
async function openFilter() {
	const trigger = container.querySelector<HTMLElement>('[aria-haspopup="menu"]');
	if (!trigger) throw new Error("Missing filter");
	await act(async () => trigger.click());
}

beforeEach(() => {
	({ root, container } = createDomRoot(document, createRoot));
	Reflect.set(window, "omp", { bots: {} });
	window.omp.bots.itemsV2 = async (device, request) => {
		if (request.action !== "botHome") throw new Error(request.action);
		reads(device, request.bot);
		return parseItemsV2Reply(request, {
			protocol: 2,
			bot: request.bot,
			workers: [],
			live: [],
			routines: [],
			backgroundTasks: device
				? [{ id: "1", title: "Monitor build", kind: "schedule" }]
				: [
						{ id: "1", title: "Run tests", kind: "terminal", startedAtMs: Date.now() },
						{ id: "2", title: "Index files", kind: "task" },
					],
			identity: { soulExists: true, memoryExists: true },
		});
	};
	useBotsStore.setState({ live: true, state: { bots, items: [] } });
});

afterEach(() => {
	act(() => root.unmount());
	container.remove();
	resetBotsForTest();
	useBotsStore.setState({ hostLive });
	showOnly("crew", []);
	reads.mockClear();
});

it("names each member's background work once and limits it to the picked members", async () => {
	useBotsStore.setState({ hostLive: () => true });
	await show();
	expect(reads).toHaveBeenCalledWith(null, local.id);
	expect(reads).toHaveBeenCalledWith(remote.device, remote.id);
	expect(rows()).toHaveLength(3);
	expect(rows()[0].textContent).toContain("Ada");
	expect(rows()[0].textContent).toContain("Run tests");
	expect(rows()[0].querySelector("[data-inspector-background-elapsed]")).toBeTruthy();
	expect(rows()[1].textContent).toContain("Index files");
	expect(rows()[2].textContent).toContain("Rex");
	expect(rows()[2].textContent).toContain("Monitor build");
	expect(container.querySelectorAll('[data-working-arc="background"]')).toHaveLength(3);
	expect(container.textContent).not.toContain("No items yet");
	act(() => showOnly("crew", [botPageKey(remote.id, remote.device)]));
	expect(rows()).toHaveLength(1);
	expect(rows()[0].textContent).toContain("Monitor build");
});

it("does not read an unbound remote feed or keep its old tasks when it disconnects", async () => {
	showOnly("crew", [botPageKey(remote.id, remote.device)]);
	await show();
	expect(reads).not.toHaveBeenCalled();
	expect(container.textContent).toContain("No items yet");
	await act(async () => useBotsStore.setState({ hostLive: () => true }));
	expect(rows()).toHaveLength(1);
	act(() => useBotsStore.setState({ hostLive }));
	expect(container.querySelector("[data-inspector-background]")).toBeNull();
	expect(container.textContent).toContain("No items yet");
});

it.each([
	["Home", local],
	["another chat before Home exists", { ...local, home: null, sessions: ["/s/other"] }],
])("lights the group rail for background jobs in %s without a remote feed", async (_, member) => {
	const { RoomRail } = await import("./RoomRail");

	const { useUiStore } = await import("../../../stores/ui");
	const members = [member, remote];
	useBotsStore.setState({ state: { bots: members, rooms: [room], items: [] } });
	const { panelVisible } = useUiStore.getState();
	useUiStore.setState({ panelVisible: false });
	try {
		await mountWithI18n(root, <RoomRail room={room} members={members.map(bot => ({ ...bot, bot }))} />);
		expect(reads.mock.calls).toEqual([[null, local.id]]);
		expect(container.querySelector('[data-rail-part="running"]')?.textContent).toBe("2");
	} finally {
		useUiStore.setState({ panelVisible });
	}
});

function WorkingMembers() {
	const { working } = useGroupWork(room);
	return <span>{[...working].join(",")}</span>;
}

it("shares background status between two groups before either list opens and drops it when a host goes away", async () => {
	const members = () => [...container.children].map(node => node.textContent);
	await mountWithI18n(
		root,
		<>
			<WorkingMembers />
			<WorkingMembers />
		</>,
	);
	expect(members()).toEqual(["ada", "ada"]);
	expect(reads.mock.calls).toEqual([[null, local.id]]);
	await act(async () => useBotsStore.setState({ hostLive: () => true }));
	expect(members()).toEqual(["ada,rex", "ada,rex"]);
	expect(reads.mock.calls).toEqual([
		[null, local.id],
		[remote.device, remote.id],
	]);
	await act(async () => useBotsStore.setState({ hostLive }));
	expect(members()).toEqual(["ada", "ada"]);
});

it("filters live member boards and distinguishes offline from zero", async () => {
	const items = bots.map((bot, i) => ({
		id: `i${i + 1}`,
		bot: bot.id,
		device: bot.device,
		number: i + 1,
		session: bot.home ?? "",
		title: `Task ${i + 1}`,
		status: "working" as const,
		activeWorkers: i,
		links: [],
		events: [],
		version: 1,
		createdAt: local.createdAt,
		updatedAt: local.createdAt,
	}));
	const original = window.omp.bots.itemsV2;
	window.omp.bots.itemsV2 = async (device, request) => {
		if (!device || request.action !== "botHome") return original(device, request);
		return parseItemsV2Reply(request, {
			protocol: 2,
			bot: remote.id,
			live: [],
			routines: [],
			identity: { soulExists: true, memoryExists: true },
			workers: (["idle", "working"] as const).map(state => ({
				session: state,
				title: state,
				cwd: "/",
				branch: null,
				since: local.createdAt,
				state,
				itemId: "i2",
			})),
		});
	};
	useBotsStore.setState({ hostLive: () => true, state: { bots, items } });
	await show();
	expect(container.querySelector("[data-member-workers]")).toBeNull();
	expect(container.textContent).not.toContain("Running");
	expect(container.textContent).toContain("Task 1");
	expect(container.textContent).toContain("Task 2");
	await openFilter();
	expect(hints()).toEqual(["Running 0", "Running 1"]);
	expect(options()[1].textContent).toContain("Rex");
	await act(async () => options()[1].click());
	expect(options()).toHaveLength(0);
	expect(container.querySelector("[data-member-workers]")).toBeNull();
	expect(container.textContent).not.toContain("Task 1");
	expect(container.textContent).toContain("Task 2");
	await openFilter();
	expect(options().map(option => option.getAttribute("aria-checked"))).toEqual(["false", "true"]);
	expect(hints()).toEqual(["Running 0", "Running 1"]);
	act(() => useBotsStore.setState({ hostLive: device => !device, state: { bots, items } }));
	expect(hints()).toEqual(["Running 0", "Offline"]);
	await act(async () => options()[1].click());
	expect(container.textContent).toContain("Task 1");
	expect(container.querySelector('[aria-label="Clear filters"]')).toBeNull();
});

it("reads a filtered-out member only in the menu and keeps failed reads distinct from zero", async () => {
	showOnly("crew", [botPageKey(remote.id, remote.device)]);
	window.omp.bots.itemsV2 = async () => {
		reads();
		throw new Error("No reply");
	};
	await show();
	expect(reads).not.toHaveBeenCalled();
	await openFilter();
	expect(reads).toHaveBeenCalledTimes(1);
	expect(hints()).toEqual(["Unavailable", "Offline"]);
	await act(async () => options()[0].click());
	expect(container.querySelector('[aria-label="Filter (2 selected)"]')).toBeTruthy();
	await openFilter();
	expect(options().map(option => option.getAttribute("aria-checked"))).toEqual(["true", "true"]);
});

it("keeps a roster-only peer visible without reading another bot's board", async () => {
	useBotsStore.setState({ state: { bots: [local], rooms: [room], items: [] } });
	await mountWithI18n(root, <RoomItems active bots={[local]} onOpen={vi.fn()} owner="crew" />);
	await openFilter();
	expect(options()[1].textContent).toContain("Rex");
	expect(hints()[1]).toBe("Offline");
	expect(reads.mock.calls).toEqual([[null, local.id]]);
});

it("uses the host's active count even when its recent worker rows are all idle", async () => {
	window.omp.bots.itemsV2 = async (_device, request) => {
		if (request.action !== "botHome") throw new Error(request.action);
		return parseItemsV2Reply(request, {
			protocol: 2,
			bot: request.bot,
			activeWorkers: 2,
			workers: [],
			live: [],
			routines: [],
			identity: { soulExists: true, memoryExists: true },
		});
	};
	await show();
	await openFilter();
	expect(hints()[0]).toBe("Running 2");
});
