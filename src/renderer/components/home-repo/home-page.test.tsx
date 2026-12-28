/** The home repo page's parts against a stubbed service: what is read again, and what a conflict or a paired page shows. */
import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { EMPTY_GITHUB_AUTH_STATE } from "../../../shared/github-auth";
import type {
	HomeCommit,
	HomeConflict,
	HomeCurator,
	HomeEdge,
	HomeHealth,
	HomeLearningSummary,
	HomeNode,
	HomePipeline,
	HomeRead,
	HomeReceipt,
	HomeRefactor,
	HomeSave,
	HomeSnapshot,
} from "../../../shared/home-repo";
import { advance, flushTimeout } from "../../test-support/clock";
import { createDomRoot, dispatch, mountWithI18n } from "../../test-support/dom-fixture";
import type { WebRuntime } from "../../web/runtime";

const { document, window, Event, HTMLElement, Node, MutationObserver } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Node,
	MutationObserver,
	IS_REACT_ACT_ENVIRONMENT: true,
	requestAnimationFrame: (callback: () => void) => setTimeout(callback, 0),
	cancelAnimationFrame: clearTimeout,
	getComputedStyle: () => ({ getPropertyValue: () => "" }),
});
Object.assign(window, { setTimeout, clearTimeout, setInterval, clearInterval });

const { createRoot } = await import("react-dom/client");
const { useGithubAuthStore } = await import("../../stores/github-auth");
const { useHomeRepoStore } = await import("../../stores/home-repo");
const { useMachineSetupStore } = await import("../../stores/machine-setup");
const { useToastStore } = await import("../../stores/toast");
const { useUiStore } = await import("../../stores/ui");
const { useTabsStore } = await import("../../stores/tabs");
const { setFocusedSessionRuntime } = await import("../../stores/session-runtime-context");
const { setWebRuntime } = await import("../../web/runtime");
const { useHomeRead, useHomeRevision } = await import("./use-home-read");
const { InboxView } = await import("./InboxView");
const { HistoryView } = await import("./HistoryView");
const { useHomeWork } = await import("./use-home-work");
const { HomeRepoPage } = await import("./HomeRepoPage");
const { HomeOnboarding } = await import("./HomeOnboarding");
const { linkMention } = await import("./use-mentions");
const { useDocumentKeys, useViewCycle } = await import("./use-document-keys");
const { linkIndex } = await import("./wiki-links");
const exportSessionHtml = vi.hoisted(() => vi.fn(async () => {}));
vi.mock("../../lib/export-session", () => ({ exportSessionHtml }));
const initialUi = useUiStore.getState();
const initialToast = useToastStore.getState();
const initialTabs = useTabsStore.getState();

const FIRST: HomeSnapshot = {
	binding: "home",
	generation: 1,
	head: "pushed",
	sync: "conflict",
	pendingProposals: 0,
	indexReady: true,
};
const HEALTH: HomeHealth = {
	op: "health",
	score: 62,
	orphans: 1234,
	brokenLinks: 8,
	staleDocs: 7,
	duplicateCandidates: 1,
	quarantined: 3,
	pending: 2,
	samples: {
		orphans: ["a.md"],
		brokenLinks: ["b.md"],
		staleDocs: ["c.md"],
		duplicateCandidates: [["d.md", "e.md"]],
	},
};
let health: HomeHealth | Error;
let refactors: HomeRefactor[];
let learned: HomeReceipt[];
let summary: HomeLearningSummary | undefined;
let commits: HomeCommit[];
let diffs: Record<string, string>;
let graph: { nodes: HomeNode[]; edges: HomeEdge[] };
let conflicts: HomeConflict[] = [];
let saves: HomeSave[] = [];
let curator: HomeCurator | undefined;
let automation: HomeSnapshot["automation"];
let pendingProposals = 0;
let blocked: HomeSnapshot["blocked"];
let applied: HomeCurator | undefined;
let pendingRepository: string | undefined;
const receipt = (fields: Partial<HomeReceipt>, title = "Lesson learned"): HomeReceipt => ({
	proposal: {
		kind: "lesson",
		title,
		problem: "It broke",
		resolution: "Fix it",
		appliesTo: ["project/atlas"],
		evidence: [],
		suggestedLinks: [],
	},
	state: "published",
	created: 0,
	commit: "1",
	...fields,
});
const read = vi.fn(async (request: HomeRead): Promise<unknown> => {
	if (request.op === "status")
		return {
			op: "status",
			snapshot: { ...FIRST, pendingProposals, curator, automation, blocked },
			repository: null,
			pendingRepository,
		};
	if (request.op === "inbox")
		return {
			op: "inbox",
			receipts: Array.from({ length: pendingProposals }, (_, at) =>
				receipt({ state: "queued", commit: null, created: at }, `Waiting ${at}`),
			),
			truncated: false,
		};
	if (request.op === "health") {
		if (health instanceof Error) throw health;
		return health;
	}
	if (request.op === "learning")
		return {
			op: "learning",
			receipts: refactors.length ? [] : [receipt({ curator: applied }), ...learned],
			refactors,
			summary,
			truncated: false,
		};
	if (request.op === "diff") return { op: "diff", oid: request.oid, diff: diffs[request.oid] ?? "" };
	if (request.op === "conflicts") return { op: "conflicts", conflicts };
	if (request.op === "document")
		return { op: "document", path: request.path, blob: "local", markdown: "a\nlocal\nc\n" };
	if (request.op === "tree") return { op: "tree", documents: [], truncated: false };
	if (request.op === "graph") return { op: "graph", ...graph, truncated: false };
	return { op: "history", commits };
});
const save = async (request: HomeSave) => {
	saves.push(request);
	conflicts = [];
	return { blob: "joined", snapshot: { ...FIRST, generation: 2, sync: "pending" } };
};

let root: Root | null = null;
let container: Element | null = null;
const mount = async (element: React.ReactNode) => {
	const made = createDomRoot(document as unknown as Document, createRoot);
	root = made.root;
	container = made.container;
	await mountWithI18n(made.root, element);
	await act(() => flushTimeout());
};
const press = async (selector: string) => {
	const target = container?.querySelector(selector);
	if (!target) throw new Error(`no ${selector}`);
	await dispatch(target, new Event("click", { bubbles: true }));
	await act(() => flushTimeout());
};

/** The inbox as the page mounts it. */
function Inbox() {
	return <InboxView leading={null} onMissing={() => {}} work={useHomeWork()} />;
}
const parts = () =>
	Object.fromEntries(
		Array.from(container?.querySelectorAll("[data-home-part]") ?? [], part => [
			part.getAttribute("data-home-part"),
			part.querySelector("h3")?.textContent,
		]),
	);

/** Each document row: its title and what was found in it. */
const findings = () =>
	Array.from(container?.querySelectorAll('[data-home-part="documents"] .omp-list-row') ?? [], row => [
		row.querySelector("[data-home-row-title]")?.textContent,
		...Array.from(row.querySelectorAll("[data-home-finding]"), badge => badge.textContent),
	]);

class Quiet {
	observe() {}
	unobserve() {}
	disconnect() {}
}
/** Every row is on screen. */
class Observer {
	constructor(private readonly seen: (entries: { isIntersecting: boolean }[]) => void) {}
	observe() {
		this.seen([{ isIntersecting: true }]);
	}
	disconnect() {}
}
beforeEach(() => {
	vi.stubGlobal("IntersectionObserver", Observer);
	vi.stubGlobal("ResizeObserver", Quiet);
	Object.assign(window, { omp: { homeRepo: { read, save, onChanged: () => () => {} } } });
	conflicts = [];
	saves = [];
	curator = undefined;
	automation = undefined;
	pendingProposals = 0;
	blocked = undefined;
	applied = undefined;
	health = HEALTH;
	refactors = [];
	learned = [];
	summary = undefined;
	commits = [{ oid: "1", subject: "one", timestamp: 0 }];
	diffs = {};
	graph = { nodes: [], edges: [] };
	pendingRepository = undefined;
	read.mockClear();
	useHomeRepoStore.setState({ phase: "connected", snapshot: FIRST, listed: true });
});
afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	vi.useRealTimers();
	Reflect.deleteProperty(document, "visibilityState");
	container?.remove();
	setWebRuntime(null as unknown as WebRuntime);
	setFocusedSessionRuntime(null);
	useTabsStore.setState(initialTabs);
	useUiStore.setState(initialUi);
	useToastStore.setState(initialToast);
	useHomeRepoStore.getState().reset();
	useGithubAuthStore.getState().reset();
	useMachineSetupStore.getState().reset();
});

it("lists every health finding under its count, runs one repair pass and refreshes on a new generation", async () => {
	setWebRuntime({ grants: () => ["host-admin", "accounts-admin"] } as Partial<WebRuntime> as WebRuntime);
	const run = Promise.withResolvers<{ snapshot: HomeSnapshot; refactored: number }>();
	const next = { ...FIRST, generation: 2 };
	const manage = vi
		.fn()
		.mockReturnValueOnce(run.promise)
		.mockResolvedValueOnce({ snapshot: next, refactored: 0 })
		.mockRejectedValueOnce(new Error("curator_busy"));
	Object.assign(window.omp.homeRepo, { manage });
	await mount(<Inbox />);
	const score = () => container?.querySelector("[data-home-score]")?.textContent;
	const button = "[data-home-refactor]";
	expect(read).toHaveBeenCalledWith({ op: "health", binding: "home" });
	expect(score()).toBe("Health 62/100");
	expect(parts()).toEqual({ documents: "Docs9" });
	expect(findings()).toEqual([
		["c.md", "Stale"],
		["b.md", "Broken links"],
		["d.md ↔ e.md", "Similar pairs"],
	]);
	expect(container?.querySelector('[data-home-part="documents"]')?.textContent).toMatch(/6 more$/);
	await press(button);
	expect(container?.querySelector(button)?.getAttribute("aria-busy")).toBe("true");
	await press(button);
	expect(manage.mock.calls).toEqual([[{ op: "runRefactor", binding: "home" }]]);
	health = { ...HEALTH, score: 74 };
	await act(async () => run.resolve({ snapshot: next, refactored: 2 }));
	expect(score()).toBe("Health 74/100");
	const feedback = () => useToastStore.getState().toasts.at(-1);
	expect(feedback()).toMatchObject({ variant: "success", message: "Applied 2 changes" });
	await press(button);
	expect(feedback()).toMatchObject({ message: "No automatic changes needed" });
	await press(button);
	expect(feedback()).toMatchObject({ variant: "warning", title: "Couldn't repair documents" });
	expect(container?.querySelector(button)?.hasAttribute("disabled")).toBe(false);
});

for (const grants of [[], ["host-admin"], ["accounts-admin"]] as const) {
	it(`keeps health visible and hides cleanup without both management grants (${grants.join() || "none"})`, async () => {
		setWebRuntime({ grants: () => grants } as Partial<WebRuntime> as WebRuntime);
		await mount(<Inbox />);
		expect(container?.querySelector("[data-home-score]")?.textContent).toBe("Health 62/100");
		expect(container?.querySelector("[data-home-refactor]")).toBeNull();
	});
}

it("retries a failed health read without blocking the rest of the inbox", async () => {
	health = new Error("index_rebuilding");
	await mount(<Inbox />);
	expect(container?.querySelector("[data-inline-notice]")?.textContent).toContain("The index is being built");
	expect(container?.querySelector("[data-home-refactor]")).toBeNull();
	expect(container?.querySelector("[data-home-curator]")).not.toBeNull();
	health = HEALTH;
	await press("[data-inline-notice] button");
	expect(container?.querySelector("[data-home-refactor]")?.textContent).toBe("Repair documents");
});

it("shows the engine behind a repair in history without a matching proposal", async () => {
	refactors = [{ commit: "1", curator: { mode: "ai", model: "Repair model" } }];
	await mount(<HistoryView leading={null} />);
	expect(container?.querySelector("[data-home-commit-curator]")?.textContent).toBe("AI · Repair model");
	expect(container?.querySelector("[data-home-revert]")).not.toBeNull();
});

const PAGE: HomeNode = {
	path: "decisions/rank.md",
	title: "Ranking",
	blob: "one",
	status: "active",
	pinned: false,
	tags: [],
	appliesTo: ["project/atlas"],
};
const changes = (...paths: string[]) =>
	paths.map(path => `diff --git a/${path} b/${path}\n--- a/${path}\n+++ b/${path}\n@@ -1 +1 @@\n-a\n+b\n`).join("");

it("says in each history row what was learned, its kind, project and document, from the receipt or the commit", async () => {
	const integrated = "Integrate verified knowledge";
	commits = [
		{ oid: "row-a", subject: integrated, timestamp: 0 },
		{ oid: "row-b", subject: integrated, timestamp: 0 },
		{ oid: "row-c", subject: "Revert knowledge change", timestamp: 0 },
		{ oid: "row-d", subject: "Update knowledge documents", timestamp: 0 },
		{ oid: "row-e", subject: "Typed by hand", timestamp: 0 },
	];
	diffs = {
		"row-a": changes("lessons/a.md", "lessons/b.md"),
		"row-b": changes(PAGE.path),
		"row-c": changes(PAGE.path),
		"row-e": changes(PAGE.path),
	};
	learned = [
		receipt({ commit: "row-a" }, "First lesson"),
		receipt({ commit: "row-a", created: 1 }, "Second lesson"),
		// The service no longer passes this title on: the document speaks for it.
		receipt({ commit: "row-c", state: "rejected" }, "…"),
	];
	useHomeRepoStore.setState({ nodes: [PAGE] });
	await mount(<HistoryView leading={null} />);
	await act(() => flushTimeout());
	const rows = Array.from(container?.querySelectorAll("[data-home-commit-row]") ?? [], row => [
		row.querySelector("[data-home-row-title]")?.textContent,
		row.querySelector("[data-home-row-detail]")?.textContent,
	]);
	expect(rows).toEqual([
		["First lesson +1", "Lesson · atlas · a +1"],
		["Ranking", "Decisions · atlas · rank.md"],
		["Ranking", "Lesson · atlas · rank.md"],
		["Edited", undefined],
		["Typed by hand", "atlas · Ranking"],
	]);
	const lessons = Array.from(container?.querySelectorAll("[data-home-lesson]") ?? [], line => line.textContent);
	expect(lessons).toEqual(["First lesson It broke → Fix it", "Second lesson It broke → Fix it"]);
	// A commit never changes: coming back reads no diff of a row again.
	read.mockClear();
	await act(async () => root?.unmount());
	await mount(<HistoryView leading={null} />);
	await act(() => flushTimeout());
	expect(read.mock.calls.filter(([request]) => request.op === "diff")).toHaveLength(1);
});

it("takes a commit's own documents and lessons without a diff, and reads older pages on demand", async () => {
	const named = (oid: string, title: string): HomeCommit => ({
		oid,
		subject: title,
		timestamp: 0,
		documents: [PAGE.path],
		knowledge: [{ title, kind: "decision", sourceProject: "example/orbit" }],
	});
	const pages: Record<number, unknown> = {
		0: { op: "history", commits: [named("own-a", "Newest"), named("own-b", "Second")], nextOffset: 2 },
		// A commit came in between the two reads, so this page starts with one already listed.
		2: { op: "history", commits: [named("own-b", "Second"), named("own-c", "Oldest")] },
	};
	const answer = read.getMockImplementation();
	read.mockImplementation(async request =>
		request.op === "history" ? pages[request.offset ?? 0] : answer?.(request),
	);
	useHomeRepoStore.setState({ nodes: [PAGE] });
	await mount(<HistoryView leading={null} />);
	const rows = () =>
		Array.from(container?.querySelectorAll("[data-home-commit-row]") ?? [], row => [
			row.querySelector("[data-home-row-title]")?.textContent,
			row.querySelector("[data-home-row-detail]")?.textContent,
		]);
	const detail = "Decision · example/orbit · Ranking";
	expect(rows()).toEqual([
		["Newest", detail],
		["Second", detail],
	]);
	await press("[data-home-commits] > button");
	expect(rows()).toEqual([
		["Newest", detail],
		["Second", detail],
		["Oldest", detail],
	]);
	expect(container?.querySelector("[data-home-commits] > button")).toBeNull();
	// Only the open commit's changes were read.
	expect(read.mock.calls.flatMap(([request]) => (request.op === "diff" ? [request.oid] : []))).toEqual(["own-a"]);
	if (answer) read.mockImplementation(answer);
});

it("says why a proposal was refused in words and marks what no check confirmed", async () => {
	const refused = (reason: string, fields: Partial<HomeReceipt> = {}) =>
		receipt({ state: "rejected", commit: null, reason, ...fields }, reason);
	learned = [
		refused("evidence_expired"),
		refused("failed_check", { evidenceKind: "check" }),
		refused("forbidden", { evidenceKind: "observation" }),
		receipt({ evidenceKind: "observation" }, "Seen once"),
	];
	await mount(<Inbox />);
	const rows = Array.from(container?.querySelectorAll('[data-home-part="rejected"] .omp-list-row') ?? [], row => [
		row.querySelector("[data-home-row-detail]")?.textContent,
		row.querySelector("[data-home-observation]")?.textContent,
	]);
	expect(rows).toEqual([
		["Evidence could not be confirmed.", undefined],
		["Evidence could not be confirmed.", undefined],
		["Not allowed", "Observation"],
	]);
	await act(async () => root?.unmount());
	await mount(<HistoryView leading={null} />);
	const lessons = Array.from(container?.querySelectorAll("[data-home-lesson]") ?? [], line => line.textContent);
	expect(lessons).toEqual(["Lesson learned It broke → Fix it", "Seen once It broke → Fix it Observation"]);
});

it("counts in the menu what the inbox lists, and shows neither a zero nor an empty part", async () => {
	pendingProposals = 2;
	conflicts = [{ path: "a.md", base: "a\n", local: "b\n", remote: "c\n", remoteHead: "theirs" }];
	health = {
		...HEALTH,
		orphans: 1,
		brokenLinks: 1,
		staleDocs: 1,
		duplicateCandidates: 0,
		samples: { orphans: [PAGE.path], brokenLinks: ["b.md"], staleDocs: [PAGE.path], duplicateCandidates: [] },
	};
	const wanted = { source: "b.md", target: null, rawTarget: "Plan", kind: "wiki" } as const;
	const broken = { ...PAGE, path: "c.md", title: "Broken", indexError: "frontmatter" } as const;
	const old = { ...PAGE, path: "archive/old.md", title: "Old", status: "superseded" };
	graph = { nodes: [PAGE, { ...PAGE, path: "b.md", title: "Asks" }, broken, old], edges: [wanted] };
	learned = [receipt({ state: "rejected", commit: null, reason: "invalid_evidence" }, "Refused")];
	useHomeRepoStore.setState({ view: "inbox" });
	await mount(<HomeRepoPage />);
	await act(async () => useHomeRepoStore.setState({ nodes: graph.nodes }));
	const inbox = () => container?.querySelector('[data-home-view="inbox"]')?.textContent;
	expect(parts()).toEqual({
		conflicts: "Conflicts1",
		proposals: "Proposals2",
		documents: "Docs3",
		rejected: "Not applied1",
	});
	// One row for a document, whatever was found in it.
	expect(findings()).toEqual([
		["Create “Plan”", "Broken links"],
		["Broken", "YAML error"],
		["Ranking", "Unlinked", "Stale"],
	]);
	expect(inbox()).toBe("Inbox6");
	expect(container?.querySelector('[data-home-part="rejected"]')?.textContent).toContain(
		"Evidence could not be confirmed.",
	);

	pendingProposals = 0;
	conflicts = [];
	learned = [];
	graph = { nodes: [], edges: [] };
	health = {
		...HEALTH,
		score: 100,
		orphans: 0,
		brokenLinks: 0,
		staleDocs: 0,
		duplicateCandidates: 0,
		samples: { orphans: [], brokenLinks: [], staleDocs: [], duplicateCandidates: [] },
	};
	await act(async () =>
		useHomeRepoStore.setState({
			nodes: [],
			snapshot: { ...FIRST, generation: 9, sync: "clean", pendingProposals: 0 },
		}),
	);
	await act(() => flushTimeout());
	expect(parts()).toEqual({});
	expect(inbox()).toBe("Inbox");
	expect(container?.querySelector("[data-home-inbox]")?.textContent).toContain("Nothing to settle");
});

it("refreshes the active device and delivered hits while the inbox is visible without a revision change", async () => {
	vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
	automation = { lastSyncAt: null, curatorDevice: null, jitHits: 0, autoSkills: 0 };
	await mount(<Inbox />);
	const detail = () => container?.querySelector("[data-home-automation]")?.getAttribute("aria-label");
	expect(detail()).toContain("Last sync —\nCurator runs on —\n");
	const visible = async (value: DocumentVisibilityState) =>
		act(async () => {
			Object.defineProperty(document, "visibilityState", { value, configurable: true });
			document.dispatchEvent(new Event("visibilitychange"));
		});
	await visible("hidden");
	read.mockClear();
	automation = { lastSyncAt: Date.now(), curatorDevice: "local", jitHits: 4, autoSkills: 2 };
	await advance(60_000);
	expect(read).not.toHaveBeenCalled();
	await visible("visible");
	expect(detail()).toMatch(/Last sync .*\d+:\d+/);
	expect(detail()).toContain("Curator runs on Local");
	automation = { ...automation, curatorDevice: { name: "Studio" }, jitHits: 5 };
	await advance(60_000);
	expect(detail()).toContain("Curator runs on Studio\nKnowledge used in chats (24h) 5\nAutomatic skills 2");
	await act(async () => root?.unmount());
	read.mockClear();
	await advance(60_000);
	expect(read).not.toHaveBeenCalled();
});

describe("the pipeline on the curator's line", () => {
	const PIPELINE: HomePipeline = {
		completedTurns: 1234,
		trackerPreserved: 40,
		checksVerified: 9,
		candidatesCreated: 3,
		queued: 1,
		published: 1,
		rejected: 0,
		droppedByReason: {},
		nextCuratorAt: null,
		quorumStatus: null,
	};
	const show = async (pipeline: Partial<HomePipeline> | undefined, pending = 0) => {
		pendingProposals = pending;
		automation = {
			lastSyncAt: null,
			curatorDevice: null,
			jitHits: 0,
			autoSkills: 0,
			...(pipeline && { pipeline: { ...PIPELINE, ...pipeline } }),
		};
		if (root) await act(async () => useHomeRepoStore.getState().refresh());
		else await mount(<Inbox />);
	};
	const text = (name: string) =>
		Array.from(container?.querySelectorAll(`[data-home-${name}]`) ?? [], item => item.textContent);

	it("sums an empty inbox up in one line and opens every stage and reason", async () => {
		await show({
			rejected: 2,
			droppedByReason: {
				firewall_blocked: 1,
				waiting_for_quorum: 50,
				unsupported_command: 7,
				no_verified_check: 32,
				evidence_expired: 0,
			},
		});
		expect(text("pipeline")).toEqual(["Turns 1,234 · Verified 9 · Candidates 3 · Published 1"]);
		// A vote still to come is no loss, however often it was tried.
		expect(text("drop")).toEqual(["No check 32", "Unsupported command 7"]);
		expect(text("next-run")).toEqual([]);
		expect(text("figure")).toEqual([]);
		await press("[data-home-pipeline]");
		expect(container?.querySelector("[data-home-pipeline]")?.getAttribute("aria-expanded")).toBe("true");
		expect(text("figure")).toEqual([
			"Turns 1,234",
			"Tracked 40",
			"Verified 9",
			"Candidates 3",
			"Queued 1",
			"Vote waits 50",
			"Published 1",
			"Rejected 2",
			"No check 32",
			"Unsupported command 7",
			"Firewall blocked 1",
		]);
		expect(text("drop")).toEqual([]);
	});

	it("shows the next run and the votes only while proposals wait", async () => {
		const waiting = {
			nextCuratorAt: Date.now() + 12 * 60_000 - 5000,
			quorumStatus: { requiredVotes: 2, receivedVotes: 1, reason: "head_mismatch" },
		} as const;
		await show(waiting, 2);
		expect(text("next-run")).toEqual(["Next run in 12m"]);
		expect(text("quorum")).toEqual(["Votes 1 · Need 2 · HEAD mismatch"]);
		expect(text("pipeline")).toEqual([]);
		for (const [reason, label] of [
			["offline", "Offline"],
			["membership_changed", "Devices changed"],
			["vote_refused", "Vote refused"],
		] as const) {
			await show({ ...waiting, quorumStatus: { ...waiting.quorumStatus, reason } }, 2);
			expect(text("quorum")).toEqual([`Votes 1 · Need 2 · ${label}`]);
		}
		// Past its time, reached, and with something lost on the way.
		const reached = { requiredVotes: 2, receivedVotes: 2, reason: null };
		await show({ nextCuratorAt: Date.now() - 1, quorumStatus: reached, rejected: 1 }, 2);
		expect(text("next-run")).toEqual(["Running soon"]);
		expect(text("quorum")).toEqual(["Votes 2 · Need 2"]);
		expect(text("pipeline")).toHaveLength(1);
		// Nothing waits any more: an old failed ballot is no news.
		await show(waiting);
		expect(text("next-run")).toEqual([]);
		expect(text("quorum")).toEqual([]);
		expect(text("pipeline")).toHaveLength(1);
	});

	it("puts the last hours and what kept turns from being saved first, and reads them again after a turn", async () => {
		const HOUR = 3_600_000;
		summary = {
			since: Date.now() - 20 * HOUR,
			notSubmitted: 21,
			accessDenied: 1,
			noEvidence: 32,
			pending: 0,
			duplicates: 4,
			failed: 0,
			published: 3,
		};
		await show({ droppedByReason: { no_verified_check: 5 } });
		expect(text("pipeline")).toEqual(["Last 12h · Published 3"]);
		expect(text("drop")).toEqual(["No evidence 32", "Not submitted 21"]);
		await press("[data-home-pipeline]");
		expect(text("figure").slice(0, 6)).toEqual([
			"Published 3",
			"No evidence 32",
			"Not submitted 21",
			"Duplicate 4",
			"Not allowed 1",
			"Turns 1,234",
		]);
		expect(text("figure").at(-1)).toBe("No check 5");
		summary = { ...summary, since: Date.now() - 1.5 * HOUR, notSubmitted: 40 };
		await show({ completedTurns: 1235 });
		await act(() => flushTimeout());
		await press("[data-home-pipeline]");
		expect(text("pipeline")).toEqual(["Last 2h · Published 3"]);
		expect(text("drop")).toEqual(["Not submitted 40", "No evidence 32"]);
	});

	it("draws nothing for a host that sends no counters", async () => {
		await show(undefined, 2);
		expect(text("curator")).toEqual(["Curator: Rule-based"]);
		for (const name of ["pipeline", "next-run", "quorum", "drop"]) expect(text(name)).toEqual([]);
	});
});

it("links a blocked path to the inbox and treats a bounded scan's total as a minimum", async () => {
	blocked = {
		total: 8,
		truncated: true,
		files: [
			{ path: "a.md", reason: "symlink" },
			{ path: "b.md", reason: "hardlink" },
			{ path: "…", reason: "personal" },
			{ path: "…", reason: "secret" },
			{ path: ".gitignore", reason: "protected" },
		],
	};
	await mount(<HomeRepoPage />);
	await press('button[data-home-firewall="blocked"]');
	expect(container?.querySelector("[data-home-inbox]")).not.toBeNull();
	expect(container?.querySelector("[data-home-blocked]")?.textContent).toContain("at least 8 files");
	expect(container?.querySelector("[data-home-more]")?.textContent).toBe("At least 3 more");
	const reasons = container?.querySelectorAll("[data-home-reason]") ?? [];
	expect(Array.from(reasons, row => row.textContent)).toEqual([
		"Symbolic link",
		"Hard link",
		"Personal data",
		"Secret or credential",
		"Protected file",
	]);
	blocked = undefined;
	await act(async () => useHomeRepoStore.getState().refresh());
	expect(container?.querySelector("[data-home-blocked]")).toBeNull();
	expect(container?.querySelector('[data-home-firewall="on"]')).not.toBeNull();
});

it("offers a sync failure shortcut only outside the inbox and never opens another binding", async () => {
	Object.assign(window.omp.homeRepo, { manage: async () => ({ error: "invalid_path", blocked }) });
	useUiStore.setState({ destination: "home" });
	await mount(<HomeRepoPage />);
	blocked = { total: 1, files: [{ path: "data.csv", reason: "not_markdown" }] };
	await press("[data-home-sync]");
	const notice = useToastStore.getState().toasts.at(-1);
	expect(notice).toMatchObject({ message: "Firewall blocked 1 file", action: { label: "Inbox" } });
	await act(async () => notice?.action?.run());
	expect(container?.querySelector("[data-home-blocked]")?.textContent).toContain("data.csv");
	useToastStore.setState(initialToast);
	await press("[data-home-sync]");
	expect(useToastStore.getState().toasts).toHaveLength(0);
	await act(async () => useHomeRepoStore.setState({ snapshot: { ...FIRST, binding: "other" }, view: "document" }));
	await act(async () => notice?.action?.run());
	expect(useHomeRepoStore.getState().view).toBe("document");
});

it("shows a read-only file at connect instead of treating every forbidden error as a public repo", async () => {
	useHomeRepoStore.setState({ phase: "disconnected", snapshot: null });
	read.mockResolvedValueOnce({
		op: "repositories",
		repositories: [{ id: "private", repository: "example/private", private: true, branch: "main" }],
		hasMore: false,
	});
	Object.assign(window.omp.homeRepo, {
		manage: async () => ({
			error: "forbidden",
			blocked: { total: 1, files: [{ path: "locked.md", reason: "read_only", detail: "never-copy-this" }] },
		}),
	});
	await mount(<HomeOnboarding />);
	await press("[data-home-connect]");
	await press("[data-home-repositories] button");
	const alert = container?.querySelector('[role="alert"]');
	expect(alert?.querySelector("[data-path-text]")?.textContent).toBe("locked.md");
	expect(alert?.querySelector("[data-home-reason]")?.textContent).toBe("Read-only");
	expect(container?.innerHTML).not.toContain("never-copy-this");
	expect(container?.textContent).not.toContain("Public repos");
	expect(container?.querySelector("[data-home-blocked] + [data-home-organize]")).not.toBeNull();
	// A refusal of the copy itself must not offer another copy.
	await press("[data-home-organize]");
	expect(container?.querySelector("[data-home-blocked]")).not.toBeNull();
	expect(container?.querySelector("[data-home-organize]")).toBeNull();
});

it("organizes only the refused source, once, then reads the new binding", async () => {
	useHomeRepoStore.setState({ phase: "disconnected", snapshot: null });
	const repository = "example/notes";
	read.mockResolvedValueOnce({
		op: "repositories",
		repositories: [{ id: "private", repository, private: true, branch: "main" }],
		hasMore: false,
	});
	const organized = Promise.withResolvers<{ snapshot: HomeSnapshot }>();
	const manage = vi
		.fn()
		.mockResolvedValueOnce({
			error: "secret_detected",
			blocked: { total: 1, files: [{ path: "notes.md", reason: "secret" }] },
		})
		.mockReturnValueOnce(organized.promise);
	Object.assign(window.omp.homeRepo, { manage });
	await mount(<HomeOnboarding />);
	await press("[data-home-connect]");
	expect(container?.querySelector("[data-home-organize]")).toBeNull();
	await press("[data-home-repositories] button");
	await press("[data-home-organize]");
	expect(container?.querySelector("[data-home-organize]")?.hasAttribute("disabled")).toBe(true);
	expect(container?.querySelector("[data-home-onboarding] input")?.hasAttribute("disabled")).toBe(true);
	await press("[data-home-organize]");
	expect(manage.mock.calls).toEqual([[{ op: "connect", repository }], [{ op: "organize", repository }]]);
	await act(async () => organized.resolve({ snapshot: FIRST }));
	expect(read).toHaveBeenCalledWith({ op: "status" });
	expect(container?.querySelector("[data-home-organize]")).toBeNull();
	expect(useHomeRepoStore.getState().phase).toBe("connected");
});

function Probe({ onAnswer }: { onAnswer: (data: unknown) => void }) {
	const { data } = useHomeRead({ op: "history" }, useHomeRevision());
	if (data) onAnswer(data);
	return null;
}

it("reads again when only the generation moved, and keeps an answer that says the same", async () => {
	const answers: unknown[] = [];
	await mount(<Probe onAnswer={data => answers.push(data)} />);
	expect(read).toHaveBeenCalledTimes(1);
	await act(async () => useHomeRepoStore.setState({ snapshot: { ...FIRST, generation: 2 } }));
	await act(() => flushTimeout());
	expect(read).toHaveBeenCalledTimes(2);
	expect(new Set(answers).size).toBe(1);
});

it("shows the selected model as settings change and links to this computer's curator from a paired tab", async () => {
	const switchTab = vi.fn(async () => {});
	const tab = { kind: "agent", cwd: "/", status: "ready", unreadDone: false } as const;
	useTabsStore.setState({
		activeTabId: "paired",
		tabs: [
			{ ...tab, id: "paired", device: "peer" },
			{ ...tab, id: "local" },
		],
		switchTab,
	});
	setFocusedSessionRuntime("paired");
	let changed!: () => void;
	const off = vi.fn();
	Object.assign(window.omp, {
		orchestration: {
			onChanged: (listener: () => void) => {
				changed = listener;
				return off;
			},
		},
	});
	useHomeRepoStore.setState({ view: "inbox" });
	await mount(<HomeRepoPage />);
	expect(container?.querySelector('[data-home-curator="rules"]')?.textContent).toBe("Curator: Rule-based");
	curator = { mode: "ai", model: "Selected model" };
	await act(async () => changed());
	expect(container?.querySelector('[data-home-curator="ai"]')?.textContent).toBe("Curator: AI · Selected model");
	await press("[data-home-curator]");
	expect(switchTab).toHaveBeenCalledWith("local");
	expect(useUiStore.getState()).toMatchObject({ destination: "settings", settingsTab: "orchestration:curator" });
	await act(async () => root?.unmount());
	expect(off).toHaveBeenCalledOnce();
});

it("keeps the engine that applied a commit separate from the current model, including rule fallback", async () => {
	const snapshot: HomeSnapshot = { ...FIRST, curator: { mode: "ai", model: "Current" } };
	useHomeRepoStore.setState({ snapshot });
	await mount(<HistoryView leading={null} />);
	const badge = () => container?.querySelector("[data-home-commit-curator]");
	expect(badge()).toBeNull();
	applied = { mode: "ai", model: "Previous" };
	await act(async () => useHomeRepoStore.setState({ snapshot: { ...snapshot, generation: 2 } }));
	expect(badge()?.textContent).toBe("AI · Previous");
	applied = { mode: "rules" };
	await act(async () => useHomeRepoStore.setState({ snapshot: { ...snapshot, generation: 3 } }));
	expect(badge()?.textContent).toBe("Rule-based");
	expect(container?.querySelector("[data-home-revert]")).not.toBeNull();
});

it("settles typed words the service refused together with the conflict, and drops the old draft", async () => {
	conflicts = [
		{ path: "a.md", base: "a\nb\nc\n", local: "a\nlocal\nc\n", remote: "a\nremote\nc\n", remoteHead: "theirs" },
	];
	const base = { path: "a.md", blob: "local", markdown: "a\nlocal\nc\n" };
	useHomeRepoStore.setState({
		documents: { "a.md": base },
		drafts: { "a.md": { text: "a\ntyped\nc\n", base } },
		saveFailure: { path: "a.md", error: new Error("revision_conflict") },
	});
	await mount(<Inbox />);
	expect(container?.querySelector("[data-home-conflict]")?.textContent).toContain("typed");
	await press('[data-merge-choice="both"]');
	const buttons = [...(container?.querySelectorAll("[data-home-merge] button") ?? [])];
	await dispatch(buttons.at(-1) as Element, new Event("click", { bubbles: true }));
	await act(() => flushTimeout());
	expect(saves).toMatchObject([
		{ path: "a.md", expectedBlob: "local", remoteHead: "theirs", markdown: "a\ntyped\nremote\nc\n" },
	]);
	expect(useHomeRepoStore.getState()).toMatchObject({ drafts: {}, clash: null, saveFailure: null });
	expect(container?.querySelector("[data-home-conflict]")).toBeNull();
});

it("lets the computer alone connect a repository, whatever a paired page was granted", async () => {
	await mount(<HomeOnboarding />);
	await press("[data-home-connect]");
	expect(container?.querySelector("[data-home-repositories]")).not.toBeNull();
	await act(async () => root?.unmount());

	setWebRuntime({ grants: () => ["host-admin", "accounts-admin"] } as Partial<WebRuntime> as WebRuntime);
	useHomeRepoStore.setState({ pendingRepository: "example/hidden" });
	await mount(<HomeOnboarding />);
	expect(container?.textContent).not.toContain("example/hidden");
	expect(container?.querySelector("[data-home-pending]")).toBeNull();
	for (const name of ["connect", "create"]) {
		await press(`[data-home-${name}]`);
		expect(container?.querySelector(`[data-home-${name}]`)?.getAttribute("aria-disabled")).toBe("true");
	}
	expect(container?.querySelector("[data-home-repositories]")).toBeNull();
	expect(container?.querySelector("[data-home-organize]")).toBeNull();
});

it("refreshes status after GitHub sign-in without a manual connect, even with an old workspace open", async () => {
	let authenticated = false;
	const auth = () => ({
		...EMPTY_GITHUB_AUTH_STATE,
		status: {
			authenticated,
			installed: true,
			login: authenticated ? "example" : null,
			version: null,
			otherAccounts: [],
		},
	});
	const startLogin = vi.fn(async () => {
		authenticated = true;
		pendingRepository = undefined;
		return auth();
	});
	const manage = vi.fn();
	Object.assign(window.omp.homeRepo, { manage });
	Object.assign(window.omp, { githubAuth: { onState: () => () => {}, refresh: auth, startLogin } });
	pendingRepository = "example/home";
	useHomeRepoStore.setState({ view: "inbox" });
	await mount(<HomeRepoPage />);
	expect(container?.querySelector("[data-home-workspace]")).not.toBeNull();
	expect(container?.querySelector("[data-home-pending]")?.textContent).toContain(pendingRepository);
	await press('[data-testid="github-sign-in-start"]');
	expect(startLogin).toHaveBeenCalledOnce();
	expect(manage).not.toHaveBeenCalled();
	expect(useHomeRepoStore.getState()).toMatchObject({ pendingRepository: null, snapshot: FIRST });
	expect(container?.querySelector("[data-home-pending]")).toBeNull();
});

const MENTION = { path: "t.md", names: ["Target page"] };
const NOTE = {
	path: "note.md",
	title: "Note",
	blob: "one",
	status: "active",
	pinned: false,
	tags: [],
	appliesTo: [],
};
const mentionIndex = linkIndex([NOTE, { ...NOTE, path: "t.md", title: "Target page" }]);

it("links a mention over the version it read, and reads again when another device saved first", async () => {
	const texts = ["see Target page", "newer words, see Target page"];
	read.mockImplementation(async request => {
		if (request.op !== "document") return { op: "status", snapshot: FIRST, repository: null };
		const at = Math.min(saves.length, 1);
		return { op: "document", path: request.path, blob: `v${at}`, markdown: texts[at] };
	});
	const homeRepo = (window as unknown as { omp: { homeRepo: { save: typeof save } } }).omp.homeRepo;
	homeRepo.save = async request => {
		if (saves.push(request) === 1) throw new Error("revision_conflict");
		return { blob: "v2", snapshot: { ...FIRST, generation: 2 } } as Awaited<ReturnType<typeof save>>;
	};
	expect(await linkMention("note.md", MENTION, mentionIndex)).toBe(true);
	expect(saves).toMatchObject([
		{ path: "note.md", expectedBlob: "v0", markdown: "see [[Target page]]" },
		{ path: "note.md", expectedBlob: "v1", markdown: "newer words, see [[Target page]]" },
	]);
	expect(saves[0]?.opId).not.toBe(saves[1]?.opId);
});

it("gives up on a mention after three newer versions, and writes nothing when it is gone", async () => {
	let text = "see Target page";
	read.mockImplementation(async request => ({ op: request.op, path: "note.md", blob: "v", markdown: text }));
	const homeRepo = (window as unknown as { omp: { homeRepo: { save: typeof save } } }).omp.homeRepo;
	homeRepo.save = async request => {
		saves.push(request);
		throw new Error("revision_conflict");
	};
	await expect(linkMention("note.md", MENTION, mentionIndex)).rejects.toThrow("revision_conflict");
	expect(saves).toHaveLength(3);
	text = "see `Target page`";
	expect(await linkMention("note.md", MENTION, mentionIndex)).toBe(false);
	expect(saves).toHaveLength(3);
});

it("joins a link to the text already typed in that document", async () => {
	const base = { path: "note.md", blob: "local", markdown: "see Target page" };
	useHomeRepoStore.setState({
		documents: { "note.md": base },
		drafts: { "note.md": { text: "typed, see Target page", base } },
	});
	expect(await linkMention("note.md", MENTION, mentionIndex)).toBe(true);
	expect(saves).toMatchObject([{ expectedBlob: "local", markdown: "typed, see [[Target page]]" }]);
});

function Keys({ pane }: { pane?: () => void }) {
	useDocumentKeys();
	return pane ? <Pane next={pane} /> : null;
}
function Pane({ next }: { next: () => void }) {
	useViewCycle(next);
	return null;
}

it("takes the menu's ⌘E for the document while the key is down, and exports for a pointer or beside the graph", async () => {
	let menu: (action: string) => void = () => {};
	const omp = (window as unknown as { omp: Record<string, unknown> }).omp;
	omp.events = {
		onMenuAction: (listener: typeof menu) => {
			menu = listener;
			return () => {};
		},
	};
	const cycled = vi.fn();
	const key = (type: string, metaKey: boolean) =>
		window.dispatchEvent(Object.assign(new Event(type), { key: "Meta", code: "MetaLeft", metaKey, ctrlKey: false }));
	exportSessionHtml.mockClear();
	await mount(<Keys pane={cycled} />);
	key("keydown", true);
	menu("export-html");
	expect([cycled.mock.calls.length, exportSessionHtml.mock.calls.length]).toEqual([1, 0]);
	key("keyup", false);
	menu("export-html");
	expect([cycled.mock.calls.length, exportSessionHtml.mock.calls.length]).toEqual([1, 1]);
	await mountWithI18n(root as Root, <Keys />);
	key("keydown", true);
	menu("export-html");
	expect([cycled.mock.calls.length, exportSessionHtml.mock.calls.length]).toEqual([1, 2]);
});
