import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";
import { act, Profiler } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Bot, Item, ItemEvent } from "../../../../shared/bots";
import { type ItemsV2Request, type ListedItem, projectLegacyItemsV2 } from "../../../../shared/items-v2";
import { I18nProvider } from "../../../lib/i18n";
import { ensureBots, resetBotsForTest, useBotsStore } from "../../../stores/bots";
import * as itemQueries from "../../../stores/item-query";
import * as homeOrder from "../bot-home-order";
import { botPageKey } from "../bot-page";
import { BotItemPage } from "./BotItemPage";
import { ItemsPane } from "./ItemsPane";
import * as itemModel from "./item-model";
import { itemPlace } from "./item-place";
import { itemUiKey, openItem, setDraft, setOrder, useItemsUi } from "./item-store";

const at = "2026-11-28T00:00:00Z";
const bot: Bot = {
	id: "b",
	name: "Courier",
	folder: "/bot",
	home: "/s",
	sessions: [],
	paused: false,
	model: null,
	autoApprove: false,
	reach: [],
	staleDays: null,
	createdAt: at,
};
const { hostLive } = useBotsStore.getState();
const remote: Bot = { ...bot, device: "desk" };
const owner = botPageKey(remote.id, remote.device);
let root: Root;
let item: Item;
const itemsV2 = vi.fn((device: string | null, request: ItemsV2Request) => {
	if (device !== "desk") throw new Error("Wrong device");
	return Promise.resolve(projectLegacyItemsV2(request, { version: "test.2", state: { bots: [bot], items: [item] } }));
});
function publish() {
	const seed = projectLegacyItemsV2(
		{ protocol: 2, action: "itemsFeed" },
		{ version: "test.2", state: { bots: [bot], items: [item] } },
	);
	if (seed.kind !== "seed") throw new Error("Expected a seed");
	const rows = seed.open.map(summary => ({ ...summary, device: "desk" }));
	useBotsStore.setState({
		live: false,
		state: {
			bots: [bot, remote],
			items: [{ ...item, title: "Other host" }, ...rows],
			remote: [{ device: "desk", online: true, name: "Desk", bots: [bot], items: rows }],
		},
	});
}
function pane() {
	return (
		<I18nProvider>
			<ItemsPane bots={[remote]} owner={owner} group={false} />
		</I18nProvider>
	);
}
function mount() {
	return act(async () => root.render(pane()));
}
function click(selector: string) {
	const button = document.querySelector<HTMLElement>(selector);
	if (!button) throw new Error(`Missing ${selector}`);
	return act(async () => button.click());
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
	}))
		vi.stubGlobal(key, value);
	Reflect.set(window, "omp", { bots: { itemsV2, artifacts: async () => ({ holder: null, artifacts: [] }) } });
	root = createRoot(globalThis.document.body);
	const events: ItemEvent[] = Array.from({ length: 52 }, (_, i) => ({ id: i + 1, actor: "bot", kind: "made", at }));
	events[0] = { id: 1, actor: "bot", kind: "asked", text: "Original question", at };
	events[51] = { id: 52, actor: "owner", kind: "answered", text: "Answer", question: 1, at };
	item = {
		id: "i",
		bot: "b",
		number: 7,
		session: "/s",
		title: "Remote item",
		status: "working",
		createdAt: at,
		updatedAt: at,
		links: [],
		events,
		version: 1,
	};
	itemsV2.mockClear();
	openItem(owner, null);
	publish();
});
afterEach(async () => {
	await act(async () => root.unmount());
	remote.workers = undefined;
	resetBotsForTest();
	useBotsStore.setState({ hostLive });
	useItemsUi.setState({ open: {}, order: {}, drafts: {} });
	vi.unstubAllGlobals();
});

it("skips another host's updates and the list's own walk while showing the list", async () => {
	let renders = 0;
	await act(async () =>
		root.render(
			<I18nProvider>
				<Profiler id="items" onRender={() => renders++}>
					<ItemsPane bots={[remote]} owner={owner} group={false} />
				</Profiler>
			</I18nProvider>,
		),
	);
	const order = useItemsUi.getState().order[owner];
	expect(order).toEqual([itemPlace(remote.id, remote.device, item.id)]);
	const mounted = renders;
	await act(async () => setOrder(owner, [...order]));
	expect.soft(renders - mounted).toBe(0);

	const before = renders;
	// Same bot and item IDs on both hosts. Only this computer's row changes.
	for (let i = 1; i <= 100; i++) {
		await act(async () => {
			useBotsStore.setState(({ state }) => ({
				state: {
					...state,
					items: [{ ...item, title: `Local ${i}` }, state.items[1]],
					remote: state.remote?.map(host => ({ ...host })),
				},
			}));
		});
	}
	expect.soft(renders - before).toBe(0);
	await act(async () => {
		item.title = "New title";
		publish();
	});
	expect(renders).toBeGreaterThan(before);
	expect(document.querySelector("[data-bot-items]")?.textContent).toContain("New title");

	// A v2 delta can replace a slot without replacing either array or the outer state.
	const { state } = useBotsStore.getState();
	await act(async () => {
		state.items[1] = { ...state.items[1], project: "Shop" };
		useBotsStore.setState({ state });
	});
	expect(document.querySelector("[data-bot-item-project]")?.textContent).toContain("Shop");
});

it("skips new arrays of the same workers and members but lists a newly added member", async ({ onTestFinished }) => {
	const show = (group: boolean, bots: Bot[]) =>
		act(async () =>
			root.render(
				<I18nProvider>
					<ItemsPane bots={bots} group={group} owner={group ? "room" : owner} />
				</I18nProvider>,
			),
		);
	const worker = { session: "/w", title: "Build", cwd: "/w", branch: null, since: at, state: "working" } as const;
	await show(false, [{ ...remote, workers: [worker] }]);
	const regroup = vi.spyOn(itemModel, "groupItems");
	onTestFinished(() => regroup.mockRestore());
	await show(false, [{ ...remote, workers: [worker] }]);
	expect.soft(regroup).toHaveBeenCalledTimes(0);

	await show(true, [remote]);
	const sort = vi.spyOn(homeOrder, "homeItemOrder");
	onTestFinished(() => sort.mockRestore());
	await show(true, [remote]);
	expect.soft(sort).toHaveBeenCalledTimes(0);
	await show(true, [remote, bot]);
	expect(sort).toHaveBeenCalled();
	expect(document.querySelector("[data-room-item-list]")?.textContent).toContain("Other host");
});

it("keeps a group's combined list in place while inspecting a member's item", async ({ onTestFinished }) => {
	// Keep a real history cursor without rendering the pagination fixture's 50 event rows on every update.
	item.events = [{ id: 1, actor: "bot", kind: "made", at }];
	publish();
	const sort = vi.spyOn(homeOrder, "homeItemOrder");
	onTestFinished(() => sort.mockRestore());
	// Each member has one item. Only the group's combined ordering reads both.
	const combined = () => sort.mock.calls.filter(([rows]) => rows.length === 2).length;
	await act(async () =>
		root.render(
			<I18nProvider>
				<ItemsPane bots={[remote, bot]} owner="crew" group />
			</I18nProvider>,
		),
	);
	const list = document.querySelector("[data-room-item-list]");
	const scroller = list?.parentElement;
	if (!scroller) throw new Error("Missing group list");
	expect(combined()).toBeGreaterThan(0);
	scroller.scrollTop = 84;
	await act(async () => openItem("crew", itemPlace(remote.id, remote.device, item.id)));
	expect(scroller.hidden).toBe(true);
	sort.mockClear();
	for (let i = 1; i <= 100; i++) {
		await act(async () => {
			item.title = `Updated ${i}`;
			item.version++;
			publish();
		});
		expect(document.querySelector("[data-bot-item-page] h2")?.textContent).toBe(`#7 Updated ${i}`);
	}
	expect.soft(combined()).toBe(0);
	expect(list?.textContent).toContain("Remote item");
	await click("[data-bot-item-back]");
	expect(document.querySelector("[data-room-item-list]")).toBe(list);
	expect(scroller.hidden).toBe(false);
	expect(scroller.scrollTop).toBe(84);
	expect(list?.textContent).toContain("Updated 100");
});

it("updates the open item without regrouping the visited list and catches up in place on Back", async ({
	onTestFinished,
}) => {
	const planned: Item = { ...item, device: remote.device, id: "later", number: 8, status: "planned" };
	const asked: Item = {
		...item,
		device: remote.device,
		status: "needs_you",
		events: [],
		question: { id: 1, text: "Which region?", options: ["eu", "us"] },
	};
	const update = (version: number) => {
		useBotsStore.setState(({ state }) => ({
			state: { ...state, items: [planned, { ...asked, title: `Question ${version}`, version }] },
		}));
	};
	update(1);
	await mount();
	await click('[data-bot-items-group="planned"] [aria-expanded]');
	const later = document.querySelector('[data-bot-item-open="later"]');
	const scroller = document.querySelector("[data-bot-items]")?.parentElement;
	if (!scroller || !later) throw new Error("Missing visited list");
	scroller.scrollTop = 72;
	await click('[data-bot-item-open="i"]');
	expect(scroller.hidden).toBe(true);
	const box = document.querySelector<HTMLTextAreaElement>("[data-bot-item-answer-box] textarea");
	await act(async () => setDraft(itemUiKey(asked), "eu"));
	const group = vi.spyOn(itemModel, "groupItems");
	onTestFinished(() => group.mockRestore());
	for (let version = 2; version <= 101; version++) {
		await act(async () => {
			update(version);
			// BotPageItems supplies a new [bot] when its surrounding page updates.
			root.render(pane());
		});
	}
	expect.soft(group).toHaveBeenCalledTimes(0);
	expect(document.querySelector("[data-bot-item-page] h2")?.textContent).toContain("Question 101");
	expect(document.querySelector("[data-bot-item-answer-box] textarea")).toBe(box);
	expect(box?.value).toBe("eu");
	await click('[data-bot-item-step="next"]');
	expect(document.querySelector("[data-bot-item-page]")?.getAttribute("data-bot-item-page")).toBe("later");
	expect(group).toHaveBeenCalledTimes(0);
	await click("[data-bot-item-back]");
	expect(scroller.hidden).toBe(false);
	expect(scroller.scrollTop).toBe(72);
	expect(document.querySelector('[data-bot-item-open="later"]')).toBe(later);
	expect(scroller.textContent).toContain("Question 101");
});

it("shows the condition with each check and never treats an earlier pass as current after a change", async () => {
	const doneMeans = "All checks pass";
	const pass = { report: "m1", generation: 1, doneMeans, passed: true, status: "passed", fingerprint: "abc" } as const;
	item.doneMeans = doneMeans;
	item.evidence = [
		{ ...pass, source: "check", command: "lint" },
		{ ...pass, source: "worker", command: "test", passed: false, status: "failed" },
		{ report: "m2", generation: 1, doneMeans, source: "review", command: "read", status: "unknown" },
		{ ...pass, source: "check", command: "build", status: "stale" },
		{ ...pass, source: "worker", command: "old", doneMeans: "Previous criterion" },
	];
	publish();
	await mount();
	await click('[data-bot-item-open="i"]');
	const checks = () => document.querySelector("[data-bot-item-checks]");
	expect(document.body.textContent).toContain(doneMeans);
	expect([...document.querySelectorAll("[data-bot-item-checks] li")].map(row => row.textContent)).toEqual([
		"PassedlintLocal",
		"FailedtestWorker",
		"UnverifiedreadReview",
		"StalebuildLocal",
		"StaleoldWorker",
	]);
	const setOnline = (online: boolean) =>
		useBotsStore.setState(({ state }) => ({
			state: { ...state, remote: state.remote?.map(host => ({ ...host, online })) },
		}));
	await act(async () => setOnline(false));
	expect(checks()?.textContent).not.toContain("Passed");
	await act(async () => setOnline(true));
	expect(checks()?.textContent).toContain("Passed");
	expect(itemsV2).toHaveBeenLastCalledWith("desk", expect.objectContaining({ afterEvent: 52 }));
	await act(async () => {
		item.version++;
		item.doneMeans = "Different criterion";
		publish();
	});
	expect(checks()?.textContent).not.toContain("Passed");
	await act(async () => {
		item.version++;
		delete item.evidence;
		publish();
	});
	expect(checks()?.textContent).toBe("Unverified");
});

it.each([
	["review", "In review"],
	["merge", "Ready to merge"],
] as const)(
	"shows the bot's %s choice on a paired list, detail and history without any worker",
	async (stage, label) => {
		item.stage = stage;
		item.events.push({ id: 53, at, actor: "bot", kind: "status", from: "working", text: stage });
		publish();
		await mount();
		const group = `[data-bot-items-group="${stage}"]`;
		expect(document.querySelector(`${group} [data-bot-item="7"] [data-worker-badge]`)?.textContent).toBe(label);
		await click('[data-bot-item-open="i"]');
		expect(document.querySelector('[data-bot-item-status="working"] [data-worker-badge]')?.textContent).toBe(label);
		expect(document.querySelector('[data-bot-item-event="status"]')?.textContent).toContain(`moved it to ${label}`);
	},
);

it.each([
	["holder", ["Build"]],
	["no holder", []],
	["unlinked holder", ["Current"]],
	["released with stale roster", []],
	["host assignment", ["Build"]],
] as const)("does not mistake an unrelated running worker for a reviewer with %s", async (assignment, expected) => {
	if (assignment === "released with stale roster") item.holderSession = null;
	if (assignment === "host assignment") item.holderSession = "tab-build";
	if (assignment !== "no holder")
		remote.workers = [
			{
				session: assignment === "holder" ? "/build" : "/current",
				tabId: assignment === "holder" ? "tab-build" : "tab-current",
				itemId: item.id,
				holdsItem: true,
				title: "Current",
				cwd: "/w",
				branch: "feature",
				since: at,
				state: "idle",
			},
		];
	item.links = [
		{ kind: "session", ref: "/old", state: "done", title: "Old" },
		{ kind: "url", ref: "https://example.com", title: "Design" },
		{ kind: "session", ref: "tab-build", state: "done", title: "Build" },
		{ kind: "session", ref: "/live", state: "working", title: "Live" },
		{ kind: "session", ref: "/other", state: "done", title: "Other" },
	];
	remote.workers = [
		{
			session: "/live",
			itemId: "another",
			title: "Live",
			cwd: "/other",
			branch: "other",
			since: at,
			state: "working",
		},
		...(remote.workers ?? []),
	];
	item.events.push({ id: 53, at, actor: "bot", kind: "worker", state: "done", link: "/old", text: "Past report" });
	publish();
	await mount();
	await click('[data-bot-item-open="i"]');
	const sessions = document.querySelectorAll('[data-bot-item-link="session"]');
	expect([...sessions].map(chip => chip.textContent)).toEqual(expected);
	expect(document.querySelector("[data-bot-item-page]")?.textContent).toContain("Design");
	expect(document.querySelector('[data-bot-item-event="worker"]')?.textContent).toContain("Past report");
});

it.each(["local", "paired", "legacy", "legacy without holder link"])(
	"keeps a linked reviewer beside the holder only while active (%s)",
	async mode => {
		const legacy = mode.startsWith("legacy");
		const holder = {
			session: "/build",
			itemId: item.id,
			holdsItem: true as const,
			title: "Build",
			cwd: "/build",
			branch: "feature",
			since: at,
			state: "idle" as const,
		};
		if (legacy) {
			remote.workers = [
				{ session: "/first", title: "First", cwd: "/old", branch: "old", since: at, state: "working" },
				holder,
				{
					session: "/look",
					tabId: "look-tab",
					title: "Inspect",
					cwd: "/elsewhere",
					branch: null,
					since: at,
					state: "working",
				},
			];
		} else item.holderSession = holder.session;
		for (const state of ["working", "waiting", "done"] as const) {
			item.version++;
			item.links = [];
			if (legacy)
				item.links.push(
					{ kind: "session", ref: "/first", state: "working", title: "First" },
					{ kind: "session", ref: "/previous", state: "done", title: "Previous" },
				);
			if (mode !== "legacy without holder link")
				item.links.push({ kind: "session", ref: holder.session, state: "done", title: holder.title });
			if (legacy || state !== "done") item.links.push({ kind: "session", ref: "look-tab", state, title: "Inspect" });
			if (mode === "local") {
				await act(async () =>
					root.render(
						<I18nProvider>
							<BotItemPage bot={bot} item={item} onBack={() => {}} onStep={() => {}} order={[]} />
						</I18nProvider>,
					),
				);
			} else {
				await act(async () => publish());
				await mount();
				await click('[data-bot-item-open="i"]');
			}
			const sessions = [...document.querySelectorAll('[data-bot-item-link="session"]')];
			expect(sessions.map(chip => chip.textContent)).toEqual(state === "done" ? ["Build"] : ["Build", "Inspect"]);
			if (state !== "done") expect(sessions[1].querySelector(`[data-item-glyph="${state}"]`)).not.toBeNull();
			if (mode !== "local") await click("[data-bot-item-back]");
		}
	},
);

it.each([1, 2])("keeps %i finished reviewer links out of the header without losing activity", async count => {
	item.links = Array.from({ length: count }, (_, i) => ({
		kind: "session",
		ref: `/review-${i}`,
		state: "done",
		title: `Reviewer ${i}`,
	}));
	item.events.push({
		id: 53,
		at,
		actor: "bot",
		kind: "worker",
		state: "done",
		link: "/review-0",
		text: "Past review",
	});
	item.reviewPassed = true;
	publish();
	await mount();
	await click('[data-bot-item-open="i"]');
	expect(document.querySelector('[data-bot-item-link="session"]')).toBeNull();
	expect(document.querySelector('[data-bot-item-event="worker"]')?.textContent).toContain("Past review");
	expect(document.querySelector('[data-bot-item-status="working"] [data-worker-badge]')?.textContent).toBe(
		"Ready to merge",
	);
});

it.each([
	["idle", "Worker idle"],
	["missing", "No worker"],
	["notStarted", "Worker not started"],
] as const)("identifies a %s worker on the paired list and detail", async (presence, label) => {
	item.workerPresence = presence;
	publish();
	await mount();
	expect(document.querySelector('[data-bot-items-group="working"]')?.textContent).toContain(label);
	await click('[data-bot-item-open="i"]');
	expect(document.querySelector("[data-bot-item-status]")?.textContent).toContain(label);
});

it("counts a merged item once as done without losing its publication status on the paired page", async () => {
	item.stage = "merge";
	item.landing = "unpublished";
	publish();
	await mount();
	expect(document.querySelector('[data-bot-items-group="merge"]')).toBeNull();
	await click('[data-bot-items-group="done"] button');
	expect(document.querySelector('[data-bot-item="7"]')?.textContent).toContain("Unpublished");
	await click('[data-bot-item-open="i"]');
	expect(document.querySelector("[data-bot-item-status]")?.textContent).toMatch(/Done.*Unpublished/);
	expect(item.status).toBe("working");
});

it("keeps a done report without review in progress on the paired list and detail", async () => {
	item.links = [{ kind: "session", ref: "/worker", state: "done" }];
	item.events.push({ id: 53, at, actor: "bot", kind: "worker", state: "done", link: "/worker" });
	publish();
	await mount();
	const row = '[data-bot-item="7"]';
	const mark = (where: string) =>
		document.querySelector(`${where} [data-item-glyph]`)?.getAttribute("data-item-glyph");
	expect(mark(row)).toBe("working");
	expect(document.querySelector(`${row} [data-bot-item-worker-done]`)).toBeNull();
	expect(itemsV2).not.toHaveBeenCalled();
	await click('[data-bot-item-open="i"]');
	const detail = '[data-bot-item-status="working"]';
	expect(mark(detail)).toBe("working");
	expect(document.querySelector(`${detail} [data-bot-item-worker-done]`)).toBeNull();
	await click("[data-bot-item-back]");
	await act(async () => {
		item.version++;
		item.links.push({ kind: "session", ref: "/running", state: "working" });
		publish();
	});
	expect(mark(row)).toBe("working");
	expect(document.querySelector(`${row} [data-working-arc]`)).not.toBeNull();
	expect(document.querySelector(`${row} [data-bot-item-worker-done]`)).toBeNull();
});

it.each([
	["starting", "In progress"],
	["queued", "Waiting"],
	["merge", "Ready to merge"],
] as const)("shows %s on the paired list and item page", async (phase, label) => {
	const startup = phase === "merge" ? undefined : phase;
	remote.workers = [
		{ session: "/worker", title: "Build", cwd: "/w/7", branch: "feature", since: at, state: "idle", startup },
	];
	item.links = [{ kind: "session", ref: "/worker", state: "done" }];
	item.reviewPassed = true;
	item.startup = startup;
	publish();
	await mount();
	expect(document.querySelector('[data-bot-item="7"] [data-worker-badge]')?.textContent).toBe(label);
	await click('[data-bot-item-open="i"]');
	expect(document.querySelector('[data-bot-item-status="working"] [data-worker-badge]')?.textContent).toBe(label);
});

it("shows a cross review on the row and page and waits for a verdict when the reviewer stops (#762)", async () => {
	const build = {
		session: "/worker",
		title: "Build",
		cwd: "/w/7",
		branch: "feature",
		since: at,
		state: "idle" as const,
	};
	const look = {
		session: "/look",
		title: "Cross review",
		reviewer: true as const,
		cwd: "/w/7",
		branch: null,
		since: at,
		live: { model: "openai/gpt-5.4", speed: "fast" as const },
	};
	const review = async (state: "working" | "idle") => {
		remote.workers = [build, { ...look, state }];
		await mount();
	};
	item.links = [{ kind: "session", ref: "/worker", state: "done" }];
	publish();
	await review("working");
	const said = (where: string) => [
		document.querySelector(`${where} [data-item-glyph]`)?.getAttribute("data-item-glyph"),
		document.querySelector(`${where} [data-bot-item-worker-done]`)?.textContent,
	];
	const row = '[data-bot-item="7"]';
	expect(said(row)).toEqual(["reviewing", "In review"]);
	expect(document.querySelector(`${row} [aria-label="Fast mode on"]`)).not.toBeNull();
	await review("idle");
	expect(document.querySelector(`${row} [data-model-speed]`)).toBeNull();
	expect(said(row)).toEqual(["review", "In review"]);
	await review("working");
	await click('[data-bot-item-open="i"]');
	const page = '[data-bot-item-status="working"]';
	expect(said(page)).toEqual(["reviewing", "In review"]);
	await review("idle");
	expect(said(page)).toEqual(["review", "In review"]);
});

it("uses the danger color for a failed session mark", () => {
	const css = readFileSync(new URL("./item-status.css", import.meta.url), "utf8");
	expect(css).toMatch(/\.bot-item-mark\[data-item-glyph="failed"\]\s*\{[^}]*color:\s*var\(--sc-danger\)/);
});

it("distinguishes an idle branch from a completed item or failed session on its detail page", async () => {
	const worker = {
		session: "/worker",
		state: "idle" as const,
		branch: "feature",
		title: "Build",
		cwd: "/bot",
		since: at,
	};
	const ownerBot = { ...bot, workers: [worker] };
	item.holderSession = "/broken";
	item.links = [
		{ kind: "session", ref: "/worker" },
		{ kind: "session", ref: "/broken", state: "failed" },
	];
	const show = () =>
		act(async () =>
			root.render(
				<I18nProvider>
					<BotItemPage bot={ownerBot} item={item} onBack={() => {}} onStep={() => {}} order={[]} />
				</I18nProvider>,
			),
		);
	await show();
	expect(document.querySelector('[data-bot-item-status] [data-item-glyph="working"]')).not.toBeNull();
	expect(document.querySelector("[data-bot-item-worker-done]")).toBeNull();
	expect(document.querySelectorAll('[data-bot-item-link="session"]')).toHaveLength(1);
	expect(document.querySelector('[data-bot-item-link="session"] [data-item-glyph="failed"]')).not.toBeNull();
	for (const status of ["done", "canceled"] as const) {
		item = { ...item, status, closedAt: at };
		await show();
		expect(document.querySelector('[data-bot-item-link="session"]')).toBeNull();
		expect(document.querySelector("[data-bot-item-status] [data-item-glyph]")?.getAttribute("data-item-glyph")).toBe(
			status === "done" ? status : undefined,
		);
		expect(document.querySelector("[data-bot-item-worker-done]")).toBeNull();
	}
});

it("requests no history for the list, and only newer events while the inspector is open", async () => {
	await mount();
	expect(itemsV2).not.toHaveBeenCalled();
	await click('[data-bot-item-open="i"]');
	expect(itemsV2.mock.calls.map(([device, request]) => [device, request])).toEqual([
		["desk", { protocol: 2, action: "itemDetail", bot: "b", id: "i" }],
	]);
	expect(document.querySelector('[data-bot-item-comment="52"]')?.textContent).toContain("Original question");
	expect(document.querySelector('[data-bot-item-comment="1"]')).toBeNull();
	await act(async () => {
		item.events.push({ id: 53, actor: "bot", kind: "commented", text: "New event", at });
		item.version++;
		publish();
	});
	expect(itemsV2).toHaveBeenCalledTimes(2);
	expect(itemsV2).toHaveBeenLastCalledWith("desk", {
		protocol: 2,
		action: "itemDetail",
		bot: "b",
		id: "i",
		afterEvent: 52,
	});
	expect(document.querySelector('[data-bot-item-comment="53"]')?.textContent).toContain("New event");
	await click("[data-bot-item-activity] button");
	expect(itemsV2).toHaveBeenLastCalledWith("desk", {
		protocol: 2,
		action: "itemDetail",
		bot: "b",
		id: "i",
		beforeEvent: 3,
	});
	expect(
		[...document.querySelectorAll("[data-bot-item-comment]")].map(node => node.getAttribute("data-bot-item-comment")),
	).toEqual(["1", "52", "53"]);
	await click("[data-bot-item-back]");
	itemsV2.mockClear();
	await act(async () => {
		item.version++;
		publish();
	});
	expect(itemsV2).not.toHaveBeenCalled();
});

/** What a control says of itself, for finding one that would change an item. */
const controls = () => [
	...document.querySelectorAll("button, input, textarea, select, [role=checkbox], [role=menuitem], [draggable=true]"),
];
const named = (node: Element) => node.getAttribute("aria-label") ?? node.textContent ?? "";

it("lists every group with nothing to check, move, close, snooze or add: a row only opens its item", async () => {
	const statuses = ["needs_you", "working", "waiting", "planned", "planned", "planned"] as const;
	const items: Item[] = statuses.map((status, index) => ({
		...item,
		id: `row-${index}`,
		number: index + 1,
		status,
		...(index === 4 && { snoozedUntil: "2999-01-01T00:00:00Z" }),
		...(index === 5 && { stale: true }),
	}));
	useBotsStore.setState({ live: false, state: { bots: [bot], items } });
	await act(async () =>
		root.render(
			<I18nProvider>
				<ItemsPane bots={[bot]} owner={bot.id} group={false} />
			</I18nProvider>,
		),
	);
	for (const folded of document.querySelectorAll<HTMLElement>('[data-bot-items-group] [aria-expanded="false"]'))
		await act(async () => folded.click());
	expect(document.querySelectorAll("[data-bot-item]")).toHaveLength(items.length);
	for (const row of document.querySelectorAll("[data-bot-item]")) {
		expect(row.querySelectorAll("button, input, [role=checkbox], [draggable=true]")).toHaveLength(1);
		expect(row.querySelector("[data-item-glyph]")?.closest('[class*="hover"][class*="hidden"]')).toBeNull();
	}
	// Beside the rows: the filter and each group's fold.
	const others = controls().filter(node => !node.closest("[data-bot-item]"));
	expect(others.map(named).filter(name => name !== "Filter")).toEqual([
		"Needs input1",
		"In progress1",
		"Waiting1",
		"Planned3",
	]);
});

it("shows an item without a control that edits it, in any status and with no question to answer", async () => {
	for (const patch of [
		{ status: "needs_you" },
		{ status: "working" },
		{ status: "waiting", wait: { text: "Vendor", at } },
		{ status: "planned", snoozedUntil: "2999-01-01T00:00:00Z", after: "x", afterNumber: 3 },
		{ status: "done", closedAt: at },
		{ status: "canceled", closedAt: at },
	] satisfies Partial<Item>[]) {
		const shown = { ...item, description: "Words", doneMeans: "Checks pass", ...patch };
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotItemPage bot={bot} item={shown} onBack={() => {}} onStep={() => {}} order={["b\0i"]} />
				</I18nProvider>,
			),
		);
		if (patch.status === "canceled") expect(document.querySelector("[data-bot-item-status]")).toBeNull();
		else expect(document.querySelector("[data-bot-item-status]")?.closest("button")).toBeNull();
		expect(controls().map(named)).toEqual(["Items", "Previous item", "Next item", "Courier Home chat"]);
	}
});

it("keeps the answer box, with the words written in it, only while the bot's question waits", async () => {
	const command = vi.fn(async () => useBotsStore.getState().state);
	useBotsStore.setState({ command });
	const question = { id: 1, text: "Which region?", options: ["eu", "us"] };
	const show = (patch: Partial<Item>) =>
		act(async () =>
			root.render(
				<I18nProvider>
					<BotItemPage bot={bot} item={{ ...item, ...patch }} onBack={() => {}} onStep={() => {}} order={[]} />
				</I18nProvider>,
			),
		);
	await show({ status: "needs_you", question });
	const box = document.querySelector<HTMLTextAreaElement>("[data-bot-item-answer-box] textarea");
	await act(async () => setDraft(itemUiKey(item), "ap, near the vendor"));
	await show({ status: "needs_you", question, version: 2 });
	expect(document.querySelector("[data-bot-item-answer-box] textarea")).toBe(box);
	expect(box?.value).toBe("ap, near the vendor");
	await click("[data-bot-item-answer-box] button");
	expect(command).toHaveBeenLastCalledWith(
		expect.objectContaining({ action: "item", id: "i", answer: { question: 1, text: "ap, near the vendor" } }),
	);
	await show({ status: "working" });
	expect(document.querySelector("[data-bot-item-answer-box]")).toBeNull();
	await show({ status: "needs_you", question: { ...question, id: 2 } });
	await click('[data-bot-item-question="2"] [data-choice="us"]');
	expect(command).toHaveBeenLastCalledWith(expect.objectContaining({ answer: { question: 2, text: "us" } }));
});

it("takes no answer to a question its host did not name, and never sends one as a comment", async () => {
	const command = vi.fn(async () => useBotsStore.getState().state);
	useBotsStore.setState({ command });
	const asked: Item = { ...item, status: "needs_you", question: { text: "Which region?", options: ["eu", "us"] } };
	await act(async () => {
		setDraft(itemUiKey(asked), "ap");
		root.render(
			<I18nProvider>
				<BotItemPage bot={bot} item={asked} onBack={() => {}} onStep={() => {}} order={[]} />
			</I18nProvider>,
		);
	});
	expect(document.querySelector("[data-bot-item-question]")?.textContent).toContain("Which region?");
	expect(document.querySelector("[data-bot-item-answer-box]")).toBeNull();
	expect(document.querySelectorAll("[data-choice]:not([disabled])")).toHaveLength(0);
	await click('[data-choice="us"]');
	expect(command).not.toHaveBeenCalled();
});

it("reports a stalled peer cursor without duplicating the last visible page", async () => {
	await mount();
	await click('[data-bot-item-open="i"]');
	item.version++;
	const page = projectLegacyItemsV2(
		{ protocol: 2, action: "itemDetail", bot: bot.id, id: item.id },
		{ version: "test.2", state: { bots: [bot], items: [item] } },
	);
	itemsV2.mockResolvedValueOnce({ ...page, afterEvent: 52, events: [item.events[51]] });
	await act(async () => publish());
	expect(itemsV2).toHaveBeenCalledTimes(2);
	expect(document.querySelector('[role="alert"]')?.textContent).toContain("Invalid item event cursor");
	expect(document.querySelectorAll('[data-bot-item-comment="52"]')).toHaveLength(1);
});

it("keeps the last good cached page when an offline cursor cycles", async () => {
	item.evidence = [{ report: "m1", generation: 1, source: "check", command: "lint", status: "passed" }];
	const head = projectLegacyItemsV2(
		{ protocol: 2, action: "itemDetail", bot: bot.id, id: item.id },
		{ version: "test.2", state: { bots: [bot], items: [item] } },
	);
	const tail = {
		...head,
		events: [{ id: 53, actor: "bot", kind: "commented", text: "Cached tail", at } satisfies ItemEvent],
	};
	const read = vi
		.spyOn(itemQueries, "cachedItemQuery")
		.mockReturnValueOnce(head)
		.mockReturnValueOnce(tail)
		.mockReturnValueOnce({ ...head, events: [item.events[51]] })
		.mockReturnValue(undefined);
	try {
		useBotsStore.setState(({ state }) => ({
			state: { ...state, remote: state.remote?.map(host => ({ ...host, online: false })) },
		}));
		openItem(owner, itemPlace(remote.id, remote.device, item.id));
		await mount();
		expect(read).toHaveBeenCalledTimes(3);
		expect(itemsV2).not.toHaveBeenCalled();
		expect(document.querySelectorAll('[data-bot-item-comment="52"]')).toHaveLength(1);
		expect(document.querySelector('[data-bot-item-comment="53"]')?.textContent).toContain("Cached tail");
		expect(document.querySelector("[data-bot-item-checks]")?.textContent).toBe("StalelintLocal");
	} finally {
		read.mockRestore();
	}
});

it.each(["done", "canceled"] as const)(
	"opens a %s number directly on its chat's host without an open list row",
	async status => {
		item.status = status;
		publish();
		openItem(owner, itemPlace(remote.id, remote.device, 7));
		await mount();
		expect(itemsV2).toHaveBeenCalledWith("desk", { protocol: 2, action: "itemDetail", bot: "b", id: 7 });
		expect(document.querySelector('[data-bot-item-page="i"] h2')?.textContent).toBe("#7 Remote item");
	},
);

it("rebuilds the expanded archive after a reopen without losing its unread-first order or its shown range", async () => {
	const local = { ...bot, itemsSeen: 1000 };
	const closed: Item[] = Array.from({ length: 51 }, (_, i) => ({
		...item,
		id: `closed-${i + 1}`,
		number: i + 1,
		status: "done",
		closedAt: at,
		events: [{ id: 2000 + i, kind: "commented", at, actor: i === 0 ? "bot" : "owner" }],
	}));
	let revision = 1;
	let wake = () => {};
	const read = vi.fn(async (_device: string | null, request: ItemsV2Request) =>
		projectLegacyItemsV2(request, { version: `test.${revision}`, state: { bots: [local], items: closed } }),
	);
	Reflect.set(window, "omp", {
		bots: {
			itemsV2: read,
			itemChange: async () => ({}),
			onItemsV2Changed: (push: (notice: { device: null; reseed: boolean }) => void) => {
				wake = () => push({ device: null, reseed: true });
				return () => {};
			},
		},
	});
	await act(async () => ensureBots());
	await act(async () =>
		root.render(
			<I18nProvider>
				<ItemsPane bots={[local]} owner={local.id} group={false} />
			</I18nProvider>,
		),
	);
	const section = '[data-bot-items-group="done"]';
	const numbers = () =>
		[...document.querySelectorAll(`${section} [data-bot-item]`)].map(row =>
			Number(row.getAttribute("data-bot-item")),
		);
	expect(document.querySelector(`${section} [aria-expanded]`)?.textContent).toContain("51");
	await click(`${section} [aria-expanded]`);
	expect(numbers()).toEqual([1, 51, 50, 49, 48]);
	await click(`${section} [role=list] > button:last-child`);
	expect(numbers()).toHaveLength(51);
	closed[0] = { ...closed[0], version: 2, closedAt: undefined, status: "working" };
	revision++;
	await act(async () => wake());
	expect(numbers()).toEqual(Array.from({ length: 50 }, (_, i) => 51 - i));
	expect(document.querySelector('[data-bot-items-group="working"] [data-bot-item="1"]')).not.toBeNull();
	expect(read.mock.calls.some(([, request]) => request.action === "itemDetail")).toBe(false);
});

it("watches the question's card where it lands once the history arrives, so Reply ↓ never sticks beside it", async () => {
	const watched: Element[] = [];
	vi.stubGlobal(
		"IntersectionObserver",
		class {
			constructor(readonly report: (entries: Partial<IntersectionObserverEntry>[]) => void) {}
			observe(node: Element) {
				watched.push(node);
				this.report([{ isIntersecting: node.isConnected, boundingClientRect: { top: 0 } as DOMRect }]);
			}
			disconnect() {}
		},
	);
	const question = { id: 1, text: "Original question", options: ["Yes", "No"] };
	const { events, ...listed } = { ...item, status: "needs_you" as const, question };
	const page = (shown: ListedItem) =>
		act(async () =>
			root.render(
				<I18nProvider>
					<BotItemPage bot={bot} item={shown} onBack={() => {}} onStep={() => {}} order={[]} />
				</I18nProvider>,
			),
		);
	// The listed row (no history yet) draws the card after the activity; its history's asked event draws it again
	// in that event's place.
	await page({ ...listed, open: true, eventCount: 0 } as unknown as ListedItem);
	const first = document.querySelector('[data-bot-item-question="1"]');
	expect(watched.at(-1)).toBe(first);
	await page({ ...listed, events } as ListedItem);
	const card = document.querySelector('[data-bot-item-question="1"]');
	expect(card).not.toBe(first);
	expect(watched.at(-1)).toBe(card);
	expect(document.querySelector("[data-bot-item-reply-jump]")).toBeNull();
});

/** Runs the page's clock past the moment a send button that just appeared ignores a press. */
function settle() {
	const now = performance.now() + 1_000;
	vi.spyOn(performance, "now").mockReturnValue(now);
}

it("asks an item's several questions one at a time on its page and sends every answer in one comment", async () => {
	const command = vi.fn(async () => useBotsStore.getState().state);
	useBotsStore.setState({ command });
	const question = {
		id: 1,
		text: "Before the release",
		options: [],
		decisions: [
			{ question: "Which region?", options: ["eu", "us"] },
			{ question: "Which checks?", options: ["smoke", "full"], multi: true },
		],
	};
	const asked = { ...item, status: "needs_you" as const, question } as ListedItem;
	await act(async () =>
		root.render(
			<I18nProvider>
				<BotItemPage bot={bot} item={asked} onBack={() => {}} onStep={() => {}} order={[]} />
			</I18nProvider>,
		),
	);
	const card = '[data-bot-item-question="1"]';
	expect(document.querySelectorAll(`${card} textarea`)).toHaveLength(1);
	expect(document.querySelector(`${card} [data-answers-send]`)).toBeNull();
	await click(`${card} [data-choice="eu"]`);
	expect(command).not.toHaveBeenCalled();
	await click(`${card} [data-answer-next]`);
	expect(document.querySelectorAll(`${card} textarea`)).toHaveLength(1);
	await click(`${card} [data-choice="smoke"]`);
	await click(`${card} [data-choice="full"]`);
	settle();
	await click(`${card} [data-answers-send]`);
	expect(command).toHaveBeenCalledWith(
		expect.objectContaining({
			action: "item",
			answer: { question: 1, text: "Which region? → eu\nWhich checks? → smoke, full" },
		}),
	);
});

it("sends one question's several picks together with the words written beside them from its page", async () => {
	const command = vi.fn(async () => useBotsStore.getState().state);
	useBotsStore.setState({ command });
	const question = {
		id: 1,
		text: "Before the release",
		options: [],
		decisions: [{ question: "Which checks?", options: ["smoke", "full"], multi: true }],
	};
	const asked = { ...item, status: "needs_you" as const, question } as ListedItem;
	await act(async () =>
		root.render(
			<I18nProvider>
				<BotItemPage bot={bot} item={asked} onBack={() => {}} onStep={() => {}} order={[]} />
			</I18nProvider>,
		),
	);
	const card = '[data-bot-item-question="1"]';
	const box = document.querySelector<HTMLTextAreaElement>(`${card} textarea`);
	if (!box) throw new Error("Expected the question's own box");
	await click(`${card} [data-choice="smoke"]`);
	await act(async () => {
		// React here started without a document, so it does not listen for `input`: its handler is called instead.
		const key = Object.keys(box).find(name => name.startsWith("__reactProps$")) ?? "";
		(box as unknown as Record<string, { onChange(event: object): void }>)[key]?.onChange({
			target: { value: "pairing" },
		});
	});
	settle();
	await click(`${card} [data-answers-send]`);
	expect(command).toHaveBeenCalledTimes(1);
	expect(command).toHaveBeenCalledWith(expect.objectContaining({ answer: { question: 1, text: "smoke, pairing" } }));
});

it("deduplicates items already closed in itemsPage against a stale itemsFeed and forces a reseed (#233)", async () => {
	const local = { ...bot };
	const make = (number: number, status: Item["status"]): Item => ({
		...item,
		id: `item-${number}`,
		number,
		title: `Task ${number}`,
		status,
		closedAt: status === "done" ? at : undefined,
		events: [{ id: 1, actor: "bot", kind: "made", at }],
	});
	const staleOpen = [make(131, "working"), make(142, "planned"), make(143, "planned")];
	const closedArchive = [make(143, "done"), make(142, "done"), make(131, "done")];
	let releaseReseed: (() => void) | null = null;
	const feedRequests: Array<{ since?: string }> = [];
	let feedCalls = 0;

	const read = vi.fn(async (_device: string | null, request: ItemsV2Request) => {
		if (request.action === "itemsFeed") {
			feedRequests.push({ since: request.since });
			feedCalls++;
			if (feedCalls === 1) {
				const seed = projectLegacyItemsV2(request, {
					version: "host.10",
					state: { bots: [local], items: staleOpen },
				});
				if (seed.kind !== "seed") throw new Error("Expected seed");
				return {
					...seed,
					counts: { [local.id]: { openCount: 3, closedTotal: 3, archiveRevision: 10 } },
				};
			}
			if (request.since !== undefined) {
				return {
					protocol: 2 as const,
					kind: "delta" as const,
					base: request.since,
					version: request.since,
					set: [],
					remove: [],
					counts: {},
				};
			}
			await new Promise<void>(resolve => {
				releaseReseed = resolve;
			});
			return projectLegacyItemsV2(request, {
				version: "host.20",
				state: { bots: [local], items: closedArchive },
			});
		}
		if (request.action === "itemsPage") {
			return projectLegacyItemsV2(request, {
				version: "host.20",
				state: { bots: [local], items: closedArchive },
			});
		}
		return projectLegacyItemsV2(request, {
			version: "host.20",
			state: { bots: [local], items: closedArchive },
		});
	});
	Reflect.set(window, "omp", {
		bots: {
			itemsV2: read,
			itemChange: async () => ({}),
			onItemsV2Changed: () => () => {},
		},
	});
	await act(async () => ensureBots());
	await act(async () =>
		root.render(
			<I18nProvider>
				<ItemsPane bots={[local]} owner={local.id} group={false} />
			</I18nProvider>,
		),
	);

	// Expand Closed group and verify #131/#142/#143 only render once in Closed and never in open groups.
	await vi.waitFor(() => expect(releaseReseed).not.toBeNull());
	await click('[data-bot-items-group="done"] [aria-expanded]');
	expect(document.querySelector('[data-bot-items-group="working"]')).toBeNull();
	expect(document.querySelector('[data-bot-items-group="planned"]')).toBeNull();
	const closedNumbers = [...document.querySelectorAll('[data-bot-items-group="done"] [data-bot-item]')].map(node =>
		Number(node.getAttribute("data-bot-item")),
	);
	expect(closedNumbers.sort((a, b) => a - b)).toEqual([131, 142, 143]);
	expect(document.querySelectorAll("[data-bot-item]")).toHaveLength(3);

	await act(async () => releaseReseed?.());
	await vi.waitFor(() => expect(useBotsStore.getState().state.items).toHaveLength(0));
	expect(feedRequests.at(-1)).toEqual({ since: undefined });
});

it("puts a project's picture before its name, and nothing on a row without one", async () => {
	item.project = "Shop front";
	publish();
	await mount();
	const badge = document.querySelector("[data-bot-item-project]");
	expect(badge?.firstElementChild?.hasAttribute("data-item-project-mark")).toBe(true);
	expect(badge?.lastElementChild?.textContent).toBe("Shop front");
	delete item.project;
	await act(async () => publish());
	expect(document.querySelector("[data-bot-item-project], [data-item-project-mark]")).toBeNull();
});

it("shows all questions without a fold above ordinary waits and omits canceled work", async () => {
	const items: Item[] = Array.from({ length: 10 }, (_, i) => ({
		...item,
		id: `task-${i}`,
		number: i + 1,
		status: i === 0 ? "canceled" : i === 1 ? "waiting" : i === 2 ? "done" : "needs_you",
	}));
	useBotsStore.setState({ live: false, state: { bots: [bot], items } });
	await act(async () =>
		root.render(
			<I18nProvider>
				<ItemsPane bots={[bot]} owner={bot.id} group={false} />
			</I18nProvider>,
		),
	);
	const rows = () =>
		Array.from(document.querySelectorAll('[data-bot-items-group="needs_you"] [data-bot-item]'), row =>
			Number(row.getAttribute("data-bot-item")),
		);
	expect(rows().sort((a, b) => a - b)).toEqual([4, 5, 6, 7, 8, 9, 10]);
	expect(document.querySelector('[data-bot-items-group="waiting"] [data-bot-item="2"]')).not.toBeNull();
	expect(document.querySelector('[data-bot-items-group="done"] [aria-expanded]')?.textContent).toBe("Done1");
	await click('[data-bot-items-group="done"] [aria-expanded]');
	expect(document.querySelector('[data-bot-item="1"]')).toBeNull();
	expect(document.querySelector('[data-bot-item="3"]')).not.toBeNull();
});
it("keeps the wait reason beside Paused and leaves approved branches ready to merge", async () => {
	const paused = {
		...bot,
		paused: true,
		workers: [
			{ session: "/branch", title: "Test", cwd: "/test", branch: "feature", since: at, state: "idle" as const },
		],
	};
	const items: Item[] = [
		{ ...item, id: "pause", number: 1, status: "working", wait: { text: "Vendor", at }, links: [] },
		{
			...item,
			id: "approved",
			number: 2,
			status: "working",
			links: [{ kind: "session", ref: "/branch", state: "done" }],
			reviewPassed: true,
		},
	];
	useBotsStore.setState({ live: false, state: { bots: [paused], items } });
	await act(async () =>
		root.render(
			<I18nProvider>
				<ItemsPane bots={[paused]} owner={paused.id} group={false} />
			</I18nProvider>,
		),
	);
	expect(document.querySelector('[data-bot-items-group="waiting"] [data-bot-item="1"]')?.textContent).toContain(
		"Paused · Vendor",
	);
	expect(document.querySelector('[data-bot-items-group="merge"] [data-bot-item="2"]')?.textContent).toContain(
		"Ready to merge",
	);
});

it("shows a confirmed zero on the paired board and detail until disconnected", async () => {
	useBotsStore.setState({ hostLive: () => true });
	item.activeWorkers = 0;
	item.workerPresence = "idle";
	publish();
	await mount();
	expect(document.querySelector("[data-worker-stopped]")?.textContent).toBe("Worker stopped · Check needed");
	await click('[data-bot-item-open="i"]');
	expect(document.querySelector("[data-bot-item-status] [data-worker-stopped]")).toBeTruthy();
	act(() => useBotsStore.setState({ hostLive: () => false }));
	expect(document.querySelector("[data-worker-stopped]")).toBeNull();
});
