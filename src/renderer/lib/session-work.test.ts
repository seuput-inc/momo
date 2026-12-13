import { describe, expect, it } from "vitest";
import type { AgentReviewItem } from "../../shared/agent-control";
import type { Bot, BotWorker } from "../../shared/bots";
import type { ListedItem } from "../../shared/items-v2";
import type { SessionSummary } from "../../shared/session-summary";
import { botWorkRuns } from "../components/bots/bot-view";
import type { SessionTab } from "../stores/tabs";
import { sessionWork, workHome } from "./session-work";

const parent: SessionTab = {
	id: "new",
	sessionId: "saved",
	sessionPath: "/home",
	cwd: "/bots/m",
	status: "ready",
	kind: "agent",
	unreadDone: false,
};
const child: SessionTab = {
	...parent,
	id: "c",
	cwd: "/code",
	sessionId: "child",
	sessionPath: "/child",
	openedBy: "old",
	openedBySession: "/home",
};
const summary: SessionSummary = {
	sessionPath: "/child",
	tabId: "c",
	status: "running",
	kind: "agent",
	cwd: "/code",
	agents: [],
};
const worker: BotWorker = {
	session: "/child",
	tabId: "c",
	title: "Task",
	cwd: "/code",
	branch: null,
	since: "",
	state: "working",
	origin: "handed",
};
const bot: Bot = {
	id: "m",
	name: "M",
	folder: parent.cwd,
	home: "/home",
	sessions: ["/home", "/other"],
	paused: false,
	model: null,
	autoApprove: false,
	reach: [],
	staleDays: null,
	lookAround: null,
	tidy: null,
	quiet: [],
	createdAt: "",
	workers: [worker],
};
const review: AgentReviewItem = {
	tabId: "c",
	state: "running",
	title: "",
	commitsAhead: 0,
	files: 0,
	added: 0,
	removed: 0,
	uncommitted: 0,
	answer: "",
};
const scope = { parent, tabs: [parent], rows: [], summaries: [] };

describe("work behind an idle pane", () => {
	it.each([undefined, ""])("keeps unrelated legacy summaries separate when tabId is %s", tabId => {
		const running = { ...summary, tabId: "" };
		if (tabId === undefined) Reflect.deleteProperty(running, "tabId");
		const idle = { ...running, sessionPath: "/unrelated", status: "ready" as const };
		expect(botWorkRuns({ ...bot, workers: [] }, [{ ...running, sessionPath: "", cwd: bot.folder }], [])).toBe(false);
		const rows = [{ path: "/child", cwd: "/code", openedBySession: "/home" }];
		expect(sessionWork({ ...scope, rows, summaries: [running, idle] })).toBe(1);
		expect(sessionWork({ ...scope, rows, summaries: [idle, running] })).toBe(1);
	});

	it.each(["starting", "restarting"] as const)(
		"ignores a bot chat merely %s while counting a starting worker",
		status => {
			const owner = { ...bot, workers: [] };
			for (const chat of [
				{ ...summary, sessionPath: "/home", status },
				{ ...summary, sessionPath: "/other", status },
				{ ...summary, cwd: bot.folder, status },
			]) {
				expect(botWorkRuns(owner, [chat], [])).toBe(false);
				expect(botWorkRuns(owner, [{ ...chat, status: "running" }], [])).toBe(true);
			}
			const queued = { ...summary, status: "starting" as const, queued: true as const };
			expect(botWorkRuns(bot, [queued], [])).toBe(true);
			expect(
				botWorkRuns(owner, [queued], [], undefined, [{ path: "/child", cwd: "/code", openedBySession: "/home" }]),
			).toBe(true);
			expect(
				botWorkRuns(owner, [queued], [], undefined, [{ path: "/home", cwd: "/code", viewPath: "/child" }]),
			).toBe(false);
			expect(sessionWork({ ...scope, bot, summaries: [queued] })).toBe(1);
		},
	);

	it.each(["openedBySession", "restoredFamily"])(
		"keeps %s when a local tab promotes a live ref to a saved journal",
		link => {
			const promoted = { ...child, openedBy: undefined, openedBySession: undefined };
			const beforeSave = { ...summary, sessionPath: "tab:c" };
			const rows = [
				{ path: "/child", cwd: "/code", [link]: "/home" },
				{ path: "/grandchild", cwd: "/code", openedBySession: "/child" },
			];
			expect(
				sessionWork({
					...scope,
					rows,
					tabs: [parent, { ...promoted, status: "running" }],
					summaries: [beforeSave],
				}),
			).toBe(1);
			expect(
				sessionWork({
					...scope,
					rows,
					tabs: [parent, promoted],
					summaries: [
						{ ...beforeSave, status: "ready" },
						{ ...summary, tabId: "g", sessionPath: "/grandchild" },
					],
				}),
			).toBe(1);
		},
	);

	it("tracks queued, starting, resumed and settling children across tab replacement, ignoring stale reviews on stop", () => {
		const count = (patch: Partial<SessionTab>) =>
			sessionWork({ ...scope, tabs: [parent, { ...child, ...patch }], reviews: { new: [review] } });
		expect(count({ status: "starting", queued: true })).toBe(1);
		expect(count({ status: "starting" })).toBe(1);
		expect(count({ resuming: true })).toBe(1);
		expect(count({ status: "running", settling: true })).toBe(1);
		expect(count({ status: "running", awaitingInput: "approval" })).toBe(0);
		for (const status of ["ready", "exited", "error", "asleep", "waiting"] as const)
			expect(count({ status })).toBe(0);
		expect(sessionWork({ ...scope, tabs: [parent, { ...child, openedBySession: "saved", status: "running" }] })).toBe(
			1,
		);
	});
	it("follows idle intermediates and review-only grandchildren, without counting duplicates or cycles", () => {
		const tabs = [parent, child];
		const grandchild = { ...review, tabId: "g" };
		expect(sessionWork({ ...scope, tabs, reviews: { c: [grandchild] } })).toBe(1);
		expect(sessionWork({ ...scope, tabs, reviews: { c: [{ ...grandchild, waiting: true }] } })).toBe(0);
		expect(
			sessionWork({
				...scope,
				tabs: [...tabs, { ...child, id: "g", sessionPath: "/g", sessionId: "g", openedBy: "c", status: "running" }],
				reviews: { c: [grandchild] },
			}),
		).toBe(1);
		const rows = [
			{ path: "/child", cwd: "", openedBySession: "/loop" },
			{ path: "/loop", cwd: "", openedBySession: "/child" },
		];
		expect(sessionWork({ ...scope, rows, summaries: [summary] })).toBe(0);
	});
	it("uses Home's handed worker, suppresses stale records and excludes sibling chats and other hosts", () => {
		const home = { ...scope, bot: workHome(parent, [bot], []) };
		expect(sessionWork(home)).toBe(1);
		expect(workHome({ ...parent, sessionPath: undefined, botChatId: bot.id }, [bot], [])).toBe(bot);
		expect(sessionWork({ ...home, bot: { ...bot, workers: [{ ...worker, state: "closed" }] } })).toBe(0);
		expect(sessionWork({ ...home, bot: { ...bot, workers: [{ ...worker, state: "idle" }] } })).toBe(0);
		expect(
			sessionWork({ ...home, bot: { ...bot, workers: [{ ...worker, state: "idle" }] }, summaries: [summary] }),
		).toBe(1);
		expect(sessionWork({ ...home, summaries: [summary], reviews: { new: [review] } })).toBe(1);
		expect(sessionWork({ ...home, summaries: [{ ...summary, status: "ready" }] })).toBe(0);
		expect(sessionWork({ ...home, summaries: [{ ...summary, ask: "input" }] })).toBe(0);
		expect(workHome(parent, [{ ...bot, device: "pc" }], [])).toBeUndefined();
		const other = { ...parent, sessionPath: "/other" };
		expect(workHome(other, [bot], [])).toBeUndefined();
		expect(
			sessionWork({
				...home,
				bot: { ...bot, workers: [] },
				summaries: [{ ...summary, sessionPath: "/other", cwd: bot.folder }],
			}),
		).toBe(0);
	});
	it("uses item links as ownership, never as proof of activity", () => {
		const count = (status: ListedItem["status"], summaries: SessionSummary[]) =>
			sessionWork({
				...scope,
				bot: { ...bot, workers: [] },
				items: [{ status, sessionLinks: ["/child"], live: true } as ListedItem],
				summaries,
			});
		expect(count("working", [summary])).toBe(1);
		expect(count("working", [])).toBe(0);
		expect(count("working", [{ ...summary, status: "ready" }])).toBe(0);
		expect(count("working", [{ ...summary, ask: "approval" }])).toBe(0);
		for (const status of ["waiting", "needs_you", "done", "canceled"] as const)
			expect(count(status, [summary])).toBe(0);
	});
	it("joins host refs, saved ids, unsaved grandchildren and subagents on a paired phone", () => {
		const remote = { ...parent, device: "pc", sessionPath: "momo-live:h" };
		const rows = [
			{ path: "momo-journal:h", sessionRef: "momo-live:h", viewPath: "C:\\Home", cwd: "" },
			{ path: "momo-journal:w", viewPath: "native", openedBySession: "c:/home", cwd: "" },
			{ path: "momo-live:g", ownerTabId: "g", openedBySession: "native", cwd: "" },
		];
		const view = { ...scope, parent: remote, tabs: [remote], rows, options: { windows: true } };
		const grandchild = { ...summary, sessionPath: "tab:g", tabId: "g" };
		expect(sessionWork({ ...view, summaries: [grandchild] })).toBe(1);
		expect(
			sessionWork({
				...view,
				summaries: [
					{
						...grandchild,
						status: "ready",
						agents: [{ id: "a", agent: "task", index: 0, startedAt: 1, status: "running" }],
					},
				],
			}),
		).toBe(1);
		expect(sessionWork({ ...view, summaries: [] })).toBe(0);
		expect(
			sessionWork({
				...view,
				bot: workHome(remote, [{ ...bot, device: "pc", home: "C:\\HOME" }], rows, view.options),
			}),
		).toBe(1);
		expect(
			sessionWork({ ...view, tabs: [remote, { ...child, status: "running", openedBySession: "momo-live:h" }] }),
		).toBe(0);
	});
	it("counts a foreign review even on a tab id collision, and remote-opened work only while connected", () => {
		const tabs = [parent, { ...child, openedBy: undefined, openedBySession: undefined }];
		expect(sessionWork({ ...scope, tabs, reviews: { new: [{ ...review, foreign: true, device: "pc" }] } })).toBe(1);
		const remoteOpened = [
			{
				device: "pc",
				sessionPath: "/child",
				tabId: "c",
				cwd: "",
				kind: "agent",
				openedBySession: "/home",
				status: "running",
			},
		] as const;
		expect(sessionWork({ ...scope, tabs, remoteOpened })).toBe(1);
		expect(sessionWork({ ...scope, tabs, remoteOpened, offline: new Set(["pc"]) })).toBe(0);
	});
});
