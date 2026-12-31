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
