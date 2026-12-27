/**
 * The invariants of `sidebarRows` over every combination of the facts a viewer gathers: folder (a project, a removed
 * project, a gone folder that is a project, an Momo worktree live, an agent's, gone), holder (none, a tab in use, a
 * tab restored asleep, a ghost, a tab the computer says holds it, at work in a window the viewer cannot see, a paired
 * device's tab this computer runs that stayed asleep), opener (a person's prompt, an agent's brief, a closed record
 * naming a listed opener, one naming a deleted one, a review list naming a chat) and chat.
 * Random worlds of those sessions are drawn with a fixed seed, so a failure names a world that reproduces.
 */
import { describe, expect, it } from "vitest";
import { wrapAgentMessage } from "./agent-control";
import { botRowOwners } from "./bot-row-owners";
import type { SessionInfo } from "./ipc-types";
import {
	CHATS_ORDER_KEY,
	familyRows,
	findSessionTab,
	holdRows,
	indexRowTabs,
	indexShownTabs,
	openerOfSessions,
	type RowActivity,
	type RowOrder,
	type RowSession,
	type RowTab,
	remoteOpenedChildren,
	rowsWaiting,
	SESSION_SLEEP_AFTER_MS,
	type SidebarFacts,
	type SidebarRows,
	sameSessionPath,
	sidebarRows,
	tabOfRow,
} from "./sidebar-rows";

const APP = "/u/code/app";
const FOLDERS = {
	app: APP,
	old: "/u/code/old",
	scr: "/tmp/scratch-3",
	wtl: "/u/.omp/wt/gui-live-1111111",
	wta: "/u/.omp/wt/gui-agent-3333333",
	wtg: "/u/.omp/wt/gui-gone-2222222",
	chat: "/u/.omp/work",
} as const;
type Folder = keyof typeof FOLDERS;
const HOLDERS = ["none", "used", "asleep", "ghost", "there", "working", "hosted"] as const;
type Holder = (typeof HOLDERS)[number];
// review: only a review list names its opener (a chat's tab), which is no row here.
const ORIGINS = ["person", "brief", "record", "lost", "review"] as const;
type Origin = (typeof ORIGINS)[number];
const BOSS = "/s/boss.jsonl";

interface Cell {
	folder: Folder;
	holder: Holder;
	origin: Origin;
	path: string;
}

it("resolves a shared folder once per listing and sees changes on the next listing", () => {
	const facts = world([
		{ folder: "app", holder: "none", origin: "person", path: "/s/one" },
		{ folder: "app", holder: "none", origin: "person", path: "/s/two" },
	]);
	let reads = 0;
	let gone = false;
	const folder = (cwd: string) => {
		if (cwd === APP) {
			reads++;
			return { gone };
		}
		return facts.folder(cwd);
	};
	expect(sidebarRows({ ...facts, folder }).folderMissing.has("/s/two")).toBe(false);
	expect(reads).toBe(1);
	gone = true;
	expect(sidebarRows({ ...facts, folder }).folderMissing.has("/s/two")).toBe(true);
	expect(reads).toBe(2);
});

it("takes owner catalog rows from the host and uses viewer tabs only to focus an existing view", () => {
	const path = "/s/started";
	const facts = world([{ folder: "app", holder: "used", origin: "person", path }]);
	const live = {
		...facts.sessions[0]!,
		path: "momo-live:started",
		ownerDeviceId: "owner",
		sessionRef: "momo-live:started",
		ownerStatus: "running",
		messageCount: 0,
		firstMessage: "",
	};
	const rows = sidebarRows({ ...facts, ownerCatalog: true, sessions: [live], hasContent: () => false });
	expect([...placements(rows).keys()]).toEqual([live.path]);
	expect(tabOfRow([{ id: "view", sessionPath: live.sessionRef }], live)?.id).toBe("view");
});

it("synthesizes a native bot view only in its registered bot folder with the owner catalog", () => {
	const path = "direct:bot-fixture";
	const cwd = "/managed/ada";
	const facts = world([{ folder: "app", holder: "used", origin: "person", path }]);
	const tabs = facts.tabs.map(tab => ({ ...tab, cwd, kind: "chat" as const, status: "running", botChatId: "ada" }));
	const botRows = botRowOwners([{ folder: cwd, home: null, sessions: [] }]);
	const rows = sidebarRows({ ...facts, tabs, sessions: [], ownerCatalog: true, botsRoot: "/managed", botRows });
	expect(rows.allGroups.some(group => group.cwd === cwd)).toBe(false);
	expect(rows.sessions).toEqual([]);
	const row = rows.botSessions.get(cwd)?.[0];
	expect(row).toMatchObject({ path, botChatId: "ada" });
	expect(tabOfRow(tabs, row!)?.status).toBe("running");
	expect(rows.chats).toEqual([]);
});

it("keeps an open conversation moved out of a deleted bot in its project", () => {
	const old = world([{ folder: "app", holder: "used", origin: "person", path: "/s/moved" }]);
	const rows = sidebarRows({
		...old,
		botsRoot: "/managed",
		sessions: old.sessions.map(row => ({ ...row, botChatId: "gone" })),
		tabs: old.tabs.map(tab => ({ ...tab, botChatId: "gone" })),
	});
	expect(placements(rows).get("/s/moved")).toEqual(placements(sidebarRows(old)).get("/s/moved"));
	expect(placements(rows).has("/s/moved")).toBe(true);
});

it("keeps an unregistered bot's live and saved chats out of project and chat rows", () => {
	const old = world([{ folder: "app", holder: "used", origin: "person", path: "/s/old" }]);
	const facts = {
		...old,
		botsRoot: "/managed",
		sessions: old.sessions.map(row => ({ ...row, cwd: "/managed/모모" })),
		tabs: old.tabs.map(tab => ({ ...tab, cwd: "/managed/모모", botChatId: "gone" })),
	};
	const rows = sidebarRows(facts);
	expect(rows.rootOf.has("/s/old")).toBe(false);
	expect(placements(rows).get("/s/old")).toBeUndefined();
});

const ALL: Cell[] = (Object.keys(FOLDERS) as Folder[]).flatMap(folder =>
	HOLDERS.flatMap(holder =>
		ORIGINS.map(origin => ({ folder, holder, origin, path: `/s/${folder}.${holder}.${origin}` })),
	),
);

function world(cells: readonly Cell[], order: "as-is" | "reversed" = "as-is"): SidebarFacts {
	const brief = wrapAgentMessage("Fix it", "Boss");
	const info = (cell: Cell, index: number): SessionInfo => ({
		path: cell.path,
		id: cell.path,
		title: cell.path,
		cwd: FOLDERS[cell.folder],
		created: new Date(Date.UTC(2026, 9, 1) + index * 60_000).toISOString(),
		modified: "2026-10-01T00:00:00Z",
		messageCount: 3,
		size: 1,
		status: "complete",
		firstMessage: cell.origin === "brief" || cell.origin === "record" || cell.origin === "lost" ? brief : "hello",
		openedBySession:
			cell.origin === "record"
				? BOSS
				: cell.origin === "lost"
					? "/s/deleted.jsonl"
					: cell.origin === "review"
						? "/s/chat-boss.jsonl"
						: null,
		...(cell.holder === "there" ? { heldOnHost: true as const } : {}),
	});
	const boss: SessionInfo = {
		...info({ folder: "app", holder: "none", origin: "person", path: BOSS }, -1),
		title: "Boss",
	};
	const sessions = [boss, ...cells.map(info)];
	// A paired device's tab this computer runs is a stand-in tab in whatever state it is (here asleep since a relaunch)
	// and a session used there.
	const tabs: RowTab[] = cells
		.filter(
			cell =>
				cell.holder === "used" || cell.holder === "asleep" || cell.holder === "ghost" || cell.holder === "hosted",
		)
		.map(cell => ({
			id: cell.holder === "hosted" ? `hosted:${cell.path}` : `t:${cell.path}`,
			sessionPath: cell.path,
			sessionId: cell.path,
			cwd: FOLDERS[cell.folder],
			kind: "agent",
			title: null,
			status: cell.holder === "asleep" || cell.holder === "hosted" ? "asleep" : "ready",
			...(cell.holder === "ghost" ? { ghost: true } : {}),
			seenAt: "2026-10-01T00:00:00Z",
		}));
	return {
		sessions: order === "reversed" ? sessions.toReversed() : sessions,
		tabs: order === "reversed" ? tabs.toReversed() : tabs,
		usedThere: new Set(
			cells.filter(cell => cell.holder === "working" || cell.holder === "hosted").map(cell => cell.path),
		),
		closed: new Set(cells.filter(cell => cell.origin === "record" || cell.origin === "lost").map(cell => cell.path)),
		projects: [
			{ path: APP, addedAt: 3 },
			{ path: FOLDERS.scr, addedAt: 2, missing: true },
		],
		removed: [FOLDERS.old],
		folder: cwd => ({
			...(cwd === FOLDERS.wtl || cwd === FOLDERS.wta || cwd === FOLDERS.wtg ? { project: APP } : {}),
			...(cwd === FOLDERS.wta ? { kind: "agent" as const } : cwd === FOLDERS.wtl ? { kind: "other" as const } : {}),
			gone: cwd === FOLDERS.scr || cwd === FOLDERS.wtg,
		}),
		workspace: FOLDERS.chat,
		titleOf: session => session.title ?? "",
		hasContent: session => session.messageCount > 0,
		archived: new Set(),
		nested: new Set(),
		order: { pinnedSessions: [], pinnedGroups: [], groupOrder: [], sessionOrder: () => undefined },
		query: "",
		nameOf: key => key,
	};
}

/** Where each session shows: `group:<key>`, `folded:<key>`, `child`, `chat`; absent when it is no row. */
function placements(rows: SidebarRows): Map<string, string[]> {
	const at = new Map<string, string[]>();
	const put = (session: RowSession, where: string) => at.set(session.path, [...(at.get(session.path) ?? []), where]);
	for (const group of rows.groups) {
		for (const session of group.sessions) put(session, `group:${group.cwd}`);
		for (const session of group.folded) put(session, `folded:${group.cwd}`);
	}
	for (const children of rows.children.values()) for (const session of children) put(session, "child");
	for (const session of rows.chats) put(session, "chat");
	return at;
}

it("does not fold a WSL session under an agent based on guest-authored prompt text", () => {
	const path = `momo-wsl:${"a".repeat(32)}`;
	const facts = world([{ folder: "app", holder: "none", origin: "brief", path }]);
	expect(placements(sidebarRows(facts)).get(path)).toEqual([`group:${APP}`]);
});

/** A small seeded generator: the same seed draws the same worlds on every run. */
function draw(seed: number): () => number {
	let state = seed >>> 0;
	return () => {
		state = (state + 0x6d2b79f5) >>> 0;
		let t = state;
		t = Math.imul(t ^ (t >>> 15), t | 1);
		t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
		return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
	};
}

const WORLDS: Cell[][] = [
	ALL,
	...Array.from({ length: 200 }, (_, index) => {
		const random = draw(index + 1);
		return ALL.filter(() => random() < 0.15);
	}),
];

const finishedFolder = (cell: Cell) => cell.folder === "wtg";
// A paired device's tab this computer runs is in use whatever its state, asleep since a relaunch included.
const usedBy = (holder: Holder) =>
	holder === "used" || holder === "there" || holder === "working" || holder === "hosted";
const heldBy = (holder: Holder) => holder !== "none";

describe("sidebarRows over every combination of folder, holder and opener", () => {
	it.each(WORLDS.map((cells, index) => [index, cells] as const))("world %i keeps every invariant", (_index, cells) => {
		const rows = sidebarRows(world(cells));
		const at = placements(rows);
		for (const cell of cells) {
			const where = at.get(cell.path) ?? [];
			const rule = `${cell.path} shows at [${where.join(", ")}]`;
			// A session is at most one row, but one nested under an opener in another project is a row of its own
			// project too (the opener BOSS is APP's; a linked worktree of APP is APP's).
			const ownProject = cell.folder === "scr" || cell.folder === "old" ? FOLDERS[cell.folder] : APP;
			if (rows.rootOf.get(cell.path) === BOSS && ownProject !== APP)
				// A removed project's session is no row of it: its opener's row lists it.
				expect(
					where.filter(place => place !== "child"),
					rule,
				).toEqual(cell.folder === "old" ? [] : [`group:${ownProject}`]);
			else expect(where.length, rule).toBeLessThanOrEqual(1);
			if (cell.origin === "brief") expect(rows.rootOf.has(cell.path), rule).toBe(false);
			// A chat is its Chats section's row whoever holds it: never nested, folded or in a project.
			if (cell.folder === "chat") {
				expect(where, rule).toEqual(["chat"]);
				continue;
			}
			// A finished worktree's session is no row anywhere (a project's, a family's or a loose child) unless a tab the
			// person uses holds it.
			if (finishedFolder(cell) && !usedBy(cell.holder)) expect(where, rule).toEqual([]);
			// A session a tab the person uses holds always has a place; a loose child keeps its own (listed while held).
			if (usedBy(cell.holder)) expect(where.length, rule).toBeGreaterThan(0);
			if (where.some(place => place.startsWith("folded:")))
				expect(rows.held.has(cell.path), rule).toBe(heldBy(cell.holder));
			// A removed project's session leaves with it unless a tab holds it.
			if (cell.folder === "old" && !heldBy(cell.holder))
				expect(
					where.filter(place => place.startsWith("group:")),
					rule,
				).toEqual([]);
			// Who holds a session never moves it: wherever it shows with no holder, it shows with any.
			if (cell.holder !== "none" && !(finishedFolder(cell) || (cell.folder === "old" && !where.includes("child")))) {
				const free = placements(sidebarRows(world([{ ...cell, holder: "none" }]))).get(cell.path) ?? [];
				if (free.length > 0) expect(where, rule).toEqual(free);
			}
			// A linked worktree's session is a row of the project it was cut from, never a group of its own.
			if (cell.folder === "wtl" || cell.folder === "wta" || cell.folder === "wtg")
				expect(
					where.filter(place => place.startsWith("group:") && place !== `group:${APP}`),
					rule,
				).toEqual([]);
			// A gone folder that is no Momo worktree is still a project: its sessions stay with it (a brief or a record
			// folds one into it as a loose child, which is still its project's).
			if (cell.folder === "scr")
				expect(
					where.filter(place => !place.endsWith(FOLDERS.scr) && place !== "child"),
					rule,
				).toEqual([]);
			if (cell.folder === "scr" && (cell.origin === "person" || cell.origin === "review"))
				expect(where, rule).toEqual([`group:${FOLDERS.scr}`]);
			// Only a closed record, an agent's brief or an agent's worktree folds a session: a review list naming an opener
			// that is no row here does not.
			if (cell.origin === "review" && cell.folder !== "wta")
				expect(
					where.some(place => place.startsWith("folded:")),
					rule,
				).toBe(false);
		}
		// No gone Momo worktree and no removed project is a group of its own unless a held session keeps it.
		expect(rows.groups.map(group => group.cwd)).not.toContain(FOLDERS.wtg);
		const old = rows.groups.find(group => group.cwd === FOLDERS.old);
		const retained = cells.filter(cell => cell.folder === "old" && heldBy(cell.holder) && cell.origin !== "record");
		expect(Boolean(old)).toBe(retained.length > 0);
		const loose = (cell: Cell) => cell.origin === "brief" || cell.origin === "lost";
		expect(old?.sessions.map(row => row.path) ?? []).toEqual(
			retained.filter(cell => !loose(cell)).map(cell => cell.path),
		);
		expect(old?.folded.map(row => row.path) ?? []).toEqual(retained.filter(loose).map(cell => cell.path));
		// A project of the list is a group with or without sessions; a gone one reads missing.
		expect(rows.groups.find(group => group.cwd === APP)?.listed).toBe(true);
		expect(rows.groups.find(group => group.cwd === FOLDERS.scr)?.missing).toBe(true);
	});

	it("places restored CLI worktrees once as project rows and a proven child under its closed parent", () => {
		const cli = ["amber", "violet", "indigo"];
		const facts = world([
			...cli.map(path => ({ path, folder: "wta" as const, holder: "asleep" as const, origin: "brief" as const })),
			{ path: "child", folder: "wta", holder: "asleep", origin: "brief" },
			{ path: "independent", folder: "app", holder: "used", origin: "person" },
		]);
		const sessions = facts.sessions.map(row =>
			row.path === BOSS || row.path === "independent"
				? row
				: {
						...row,
						firstMessage: wrapAgentMessage("Same task", 'outside process "cli" (self-declared)'),
						restoredFamily: row.path === "child" ? BOSS : null,
					},
		);
		for (const tabs of [facts.tabs, []]) {
			const draw = (rows: SessionInfo[], order = facts.order) =>
				sidebarRows({ ...facts, sessions: rows, tabs, order });
			const rows = draw(sessions);
			expect(rows.children.get(BOSS)?.map(row => row.path)).toEqual(["child"]);
			const where = placements(rows);
			for (const path of [...cli, "independent"]) expect(where.get(path)).toEqual([`group:${APP}`]);
			expect(where.get("child")).toEqual(["child"]);
			expect(placements(draw(sessions.filter(row => row.path !== BOSS))).get("child")).toEqual([`group:${APP}`]);
			expect(draw(sessions, { ...facts.order, sessionParents: { child: "independent" } }).rootOf.get("child")).toBe(
				"independent",
			);
		}
		const missing = facts.tabs.map(tab =>
			tab.sessionPath === "child" ? { ...tab, openedBySession: "absent" } : tab,
		);
		expect(placements(sidebarRows({ ...facts, sessions, tabs: missing })).get("child")).toEqual([`group:${APP}`]);
	});

	it("shows a newly opened unindexed worktree once and keeps real review outcomes without requiring a parent", () => {
		const facts = world([{ path: "fresh", folder: "wta", holder: "used", origin: "brief" }]);
		const rows = sidebarRows({ ...facts, sessions: facts.sessions.filter(row => row.path !== "fresh") });
		expect(placements(rows).get("fresh")).toEqual([`group:${APP}`]);
		const failed = facts.sessions.map(row =>
			row.path === "fresh" ? { ...row, restoredFamily: null, status: "error" as const } : row,
		);
		expect(placements(sidebarRows({ ...facts, sessions: failed })).get("fresh")).toEqual([`folded:${APP}`]);
		for (const childProblem of ["failed", "unmerged"] as const) {
			const sessions = facts.sessions.map(row =>
				row.path === "fresh" ? { ...row, restoredFamily: null, childProblem } : row,
			);
			const reviewed = sidebarRows({ ...facts, sessions });
			expect(placements(reviewed).get("fresh")).toEqual([`folded:${APP}`]);
			expect(reviewed.groups.find(group => group.cwd === APP)?.folded[0]?.childProblem).toBe(childProblem);
		}
	});

	it("drops a removed project after its last unassigned child is no longer held", () => {
		const cell: Cell = { folder: "old", holder: "used", origin: "lost", path: "/s/child" };
		const oldGroup = (holder: Holder) =>
			sidebarRows(world([{ ...cell, holder }])).groups.find(group => group.cwd === FOLDERS.old);
		expect(oldGroup("used")).toMatchObject({ sessions: [], folded: [{ path: cell.path }] });
		expect(oldGroup("none")).toBeUndefined();
	});

	it.each(WORLDS.slice(0, 40).map((cells, index) => [index, cells] as const))(
		"world %i draws the same rows whatever order its facts arrive in",
		(_index, cells) => {
			const shape = (rows: SidebarRows) => ({
				groups: rows.groups.map(group => [
					group.cwd,
					group.sessions.map(row => row.path),
					group.folded.map(row => row.path),
				]),
				chats: rows.chats.map(row => row.path),
				children: [...rows.children].map(([root, children]) => [root, children.map(row => row.path)]).sort(),
			});
			expect(shape(sidebarRows(world(cells, "reversed")))).toEqual(shape(sidebarRows(world(cells))));
		},
	);

	// The owner's report, 9 Nov 2026: selecting a session reshuffled the list. A click opens a tab on the session or
	// wakes the one that holds it; neither may move any row, the clicked one included, in a list the person ordered by
	// hand or not, archived rows included.
	it.each(
		WORLDS.slice(0, 60).flatMap((cells, index) => [
			[index, "by creation", cells] as const,
			[index, "by hand", cells] as const,
		]),
	)("world %i (%s) moves no row when a session is selected", (index, order, cells) => {
		const shape = (rows: SidebarRows) => ({
			groups: rows.groups.map(group => [
				group.cwd,
				group.sessions.map(row => row.path),
				group.folded.map(row => row.path),
			]),
			chats: rows.chats.map(row => row.path),
			children: [...rows.children].map(([root, children]) => [root, children.map(row => row.path)]).sort(),
			archived: rows.archived.map(row => row.path),
		});
		const plain = world(cells);
		const archived = new Set(cells.filter((_cell, at) => (at + index) % 5 === 0).map(cell => cell.path));
		const drawn = sidebarRows({ ...plain, archived });
		// A hand order: each list's rows reversed, with its newest row (the last) left out: new since the person last
		// moved one.
		const byHand = new Map([
			...drawn.groups.map(
				group =>
					[
						group.cwd,
						group.sessions
							.map(row => row.path)
							.slice(0, -1)
							.toReversed(),
					] as const,
			),
			[
				CHATS_ORDER_KEY,
				drawn.chats
					.map(row => row.path)
					.slice(0, -1)
					.toReversed(),
			] as const,
		]);
		const facts: SidebarFacts = {
			...plain,
			archived,
			order: { ...plain.order, sessionOrder: list => (order === "by hand" ? byHand.get(list) : undefined) },
		};
		const before = sidebarRows(facts);
		for (const path of [...placements(before).keys(), ...before.archived.map(row => row.path)]) {
			const cell = cells.find(entry => entry.path === path);
			const held = facts.tabs.find(tab => tab.sessionPath === path && !tab.id.startsWith("hosted:"));
			const tabs: RowTab[] = held
				? facts.tabs.map(tab => (tab === held ? { ...tab, status: "ready", ghost: undefined } : tab))
				: [
						...facts.tabs,
						{
							id: `click:${path}`,
							sessionPath: path,
							sessionId: path,
							cwd: cell ? FOLDERS[cell.folder] : APP,
							kind: "agent",
							title: null,
							status: "starting",
							seenAt: "2026-11-09T00:00:00Z",
						},
					];
			expect(shape(sidebarRows({ ...facts, tabs })), `select ${path}`).toEqual(shape(before));
		}
	});

	it("never lets a tab restored asleep or a ghost list a finished worktree's session no tab in use holds", () => {
		for (const origin of ORIGINS) {
			const alone = placements(sidebarRows(world([{ folder: "wtg", holder: "none", origin, path: "/s/x" }])));
			for (const holder of ["asleep", "ghost"] as const)
				expect(
					placements(sidebarRows(world([{ folder: "wtg", holder, origin, path: "/s/x" }]))).get("/s/x"),
				).toEqual(alone.get("/s/x"));
		}
	});

	// The orphan case the family guard alone missed: a session an agent opened in an Momo worktree that is gone, whose
	// opener is deleted (no listed row, by record or by brief), no tab in use holding it. It was folded into the checkout
	// its closed record named and, failed or unmerged, came back as a loose child of the project.
	it("lists no loose child of a finished worktree whose opener is gone, whatever its record names", () => {
		for (const origin of ["record", "lost", "brief"] as const) {
			const facts = world([{ folder: "wtg", holder: "none", origin, path: "/s/orphan" }]);
			const rows = sidebarRows({ ...facts, sessions: facts.sessions.filter(session => session.path !== BOSS) });
			expect(rows.rootOf.has("/s/orphan"), origin).toBe(false);
			expect(placements(rows).get("/s/orphan"), origin).toBeUndefined();
		}
	});
});

describe("remoteOpenedChildren: a session opened on a paired device nests where a local one would", () => {
	const CHILD = "/s/child.jsonl";
	const listed = (path: string, minute: number, openedBySession: string | null): SessionInfo => ({
		path,
		id: path,
		title: path,
		cwd: APP,
		created: new Date(Date.UTC(2026, 9, 2) + minute * 60_000).toISOString(),
		modified: "2026-10-02T00:00:00Z",
		messageCount: 3,
		size: 1,
		status: "complete",
		firstMessage: "hello",
		openedBySession,
	});
	const remote = (id: string, opener: Pick<RowTab, "openedBy" | "openedBySession">): RowTab => ({
		id,
		sessionPath: `C:\\s\\${id}.jsonl`,
		sessionId: id,
		cwd: "C:\\work",
		kind: "agent",
		title: null,
		status: "ready",
		seenAt: "2026-10-02T00:00:00Z",
		device: "dev-win",
		...opener,
	});
	/** This computer's rows as its sidebar builds them, with what each session opened recorded: BOSS opened CHILD. */
	function computer(tabs: RowTab[]) {
		const base = world([]);
		const facts: SidebarFacts = { ...base, sessions: [...base.sessions, listed(CHILD, 2, BOSS)], tabs };
		const rows = sidebarRows(facts);
		return { rows, nest: (id: string) => remoteOpenedChildren(tabs, rows).get(id) };
	}

	it("puts what an opened session opened under the session that started its chain, as a local child", () => {
		const { rows, nest } = computer([remote("r1", { openedBySession: CHILD })]);
		expect(rows.rootOf.get(CHILD)).toBe(BOSS);
		expect(nest("r1")).toBe(BOSS);
	});

	it("nests under an opener that wrote no session file yet, whose row goes by its live reference", () => {
		const base = world([]);
		const live = "momo-live:opener";
		const opener: RowTab = {
			id: "t-opener",
			cwd: APP,
			kind: "agent",
			title: null,
			status: "ready",
			seenAt: "2026-10-02T00:00:00Z",
		};
		const row = { ...listed(live, 3, null), sessionRef: live, liveRef: live, ownerTabId: opener.id };
		for (const sessionPath of [undefined, "/s/not-written-yet.jsonl"]) {
			const tabs = [{ ...opener, sessionPath }, remote("r1", { openedBy: opener.id })];
			const rows = sidebarRows({ ...base, sessions: [...base.sessions, row], ownerCatalog: true, tabs });
			expect(rows.sessions.some(session => session.path === live)).toBe(true);
			expect(remoteOpenedChildren(tabs, rows).get("r1"), String(sessionPath)).toBe(live);
		}
	});

	it("leaves to its device a tab whose opener is no session of this computer", () => {
		const { nest } = computer([remote("r1", { openedBySession: "/s/elsewhere.jsonl" }), remote("r2", {})]);
		expect(nest("r1")).toBeUndefined();
		expect(nest("r2")).toBeUndefined();
	});

	it("keeps a remote worker on its own device even when a local tab holds the bot's Home", () => {
		const cwd = "/managed/ada";
		const home: RowTab = {
			id: "ada",
			sessionPath: BOSS,
			cwd,
			kind: "agent",
			title: null,
			status: "ready",
			seenAt: "2026-10-02T00:00:00Z",
		};
		const worker = remote("worker", { openedBy: home.id, openedBySession: BOSS });
		const facts = {
			...world([]),
			tabs: [home],
			sessions: [{ ...listed(BOSS, 1, null), cwd }],
			botRows: botRowOwners([{ folder: cwd, home: BOSS, sessions: [BOSS] }]),
		};
		const { remote: nested, rows } = familyRows(facts, [home, worker]);
		expect(rows.botSessions.get(cwd)?.[0]?.path).toBe(BOSS);
		expect(nested.has(worker.id)).toBe(false);
	});
});

// The owner's report, 8 Nov 2026: a session opened from project yuyu-mos in folder seuoffice showed only under its
// opener; seuoffice listed nothing. A session's project is its own folder's; nesting under an opener is one more place.
describe("a session opened in another project is a row of its own project too", () => {
	const OTHER = "/u/code/other";
	const KID = "/s/kid.jsonl";
	const opened = (cwd: string, tab: boolean): SidebarFacts => {
		const base = world([]);
		const kid: SessionInfo = {
			path: KID,
			id: KID,
			title: "kid",
			cwd,
			created: "2026-10-02T00:00:00Z",
			modified: "2026-10-02T00:00:00Z",
			messageCount: 3,
			size: 1,
			status: "complete",
			firstMessage: wrapAgentMessage("Set it up", "Boss"),
			openedBySession: tab ? null : BOSS,
		};
		const tabs: RowTab[] = tab
			? [
					{ id: "t-boss", sessionPath: BOSS, cwd: APP, kind: "agent", title: null, status: "ready", seenAt: "x" },
					{
						id: "t-kid",
						sessionPath: KID,
						cwd,
						kind: "agent",
						title: null,
						status: "ready",
						openedBy: "t-boss",
						seenAt: "x",
					},
				]
			: [];
		return { ...base, sessions: [...base.sessions, kid], tabs };
	};

	it("lists it under its opener and in its own folder's project, held by a tab or not", () => {
		for (const tab of [true, false]) {
			const rows = sidebarRows(opened(OTHER, tab));
			expect(rows.rootOf.get(KID), `tab ${tab}`).toBe(BOSS);
			expect(placements(rows).get(KID), `tab ${tab}`).toEqual([`group:${OTHER}`, "child"]);
			// The same row object in both places: one session, not a copy.
			const inGroup = rows.groups.find(group => group.cwd === OTHER)?.sessions.find(row => row.path === KID);
			expect(rows.children.get(BOSS)?.includes(inGroup as RowSession)).toBe(true);
		}
	});

	it("keeps one in its opener's project, a worktree of it included, only under the opener", () => {
		for (const cwd of [APP, FOLDERS.wtl, FOLDERS.wta])
			for (const tab of [true, false]) expect(placements(sidebarRows(opened(cwd, tab))).get(KID)).toEqual(["child"]);
	});
});

describe("a session whose folder is gone", () => {
	it("stays a row of its project and is marked folder-missing; one in a live folder is not", () => {
		const rows = sidebarRows(
			world([
				{ folder: "scr", holder: "none", origin: "person", path: "/s/in-gone" },
				{ folder: "app", holder: "none", origin: "person", path: "/s/in-live" },
			]),
		);
		expect(placements(rows).get("/s/in-gone")).toEqual([`group:${FOLDERS.scr}`]);
		expect(rows.folderMissing.has("/s/in-gone")).toBe(true);
		expect(rows.folderMissing.has("/s/in-live")).toBe(false);
		expect(rows.folderMissing.has(BOSS)).toBe(false);
	});

	it("marks no finished Momo worktree session, which is no row at all, but marks one a tab in use holds", () => {
		const none = sidebarRows(world([{ folder: "wtg", holder: "none", origin: "person", path: "/s/fin" }]));
		expect(placements(none).get("/s/fin")).toBeUndefined();
		expect(none.folderMissing.has("/s/fin")).toBe(false);
		const used = sidebarRows(world([{ folder: "wtg", holder: "used", origin: "person", path: "/s/fin" }]));
		expect(used.folderMissing.has("/s/fin")).toBe(true);
	});
});

/** Every row a sidebar draws itself, top to bottom: each project's key and rows, then Chats and Archived. */
function drawn(rows: SidebarRows): string[] {
	return [
		...rows.groups.flatMap(group => [`group:${group.cwd}`, ...group.sessions.map(session => session.path)]),
		...rows.chats.map(session => `chat:${session.path}`),
		...rows.archived.map(session => `archived:${session.path}`),
	];
}

// The owner's report (9 Nov 2026): a session another omp started took the top of its project while the pointer rested
// on the row below, and the click selected the newcomer. While the person aims at the list, nothing moves.
describe("holdRows: what the person aims at keeps its place", () => {
	it.each(WORLDS.slice(0, 60).map((cells, index) => [index, cells, WORLDS[index + 1] ?? ALL] as const))(
		"world %i drawn over the next one moves no row, says what each row says now and leaves an empty place",
		(_index, before, after) => {
			const shown = sidebarRows(world(before));
			const now = sidebarRows(world(after, "reversed"));
			const held = holdRows(shown, now);
			// Every row keeps its place; a project that left goes whole.
			const kept = {
				...shown,
				groups: shown.groups.filter(group => now.groups.some(item => item.cwd === group.cwd)),
			};
			expect(drawn(held)).toEqual(drawn(kept));
			// A row still in its list says what it says now; one that left its list is an empty place.
			const lists = [
				...held.groups.map(
					group => [group.sessions, now.groups.find(item => item.cwd === group.cwd)?.sessions] as const,
				),
				[held.chats, now.chats] as const,
				[held.archived, now.archived] as const,
			];
			for (const [rows, fresh] of lists) {
				const byPath = new Map(fresh?.map(session => [session.path, session]));
				for (const session of rows) {
					const found = byPath.get(session.path);
					if (found) expect(session).toBe(found);
					else expect(session.departed).toBe(true);
				}
			}
			const paths = (rows: SidebarRows) =>
				drawn(rows).flatMap(key => (key.startsWith("group:") ? [] : [key.replace(/^\w+:/, "")]));
			expect(rowsWaiting(held, now)).toBe(paths(now).filter(path => !paths(held).includes(path)).length);
			// Held again over the same change, nothing more moves.
			expect(drawn(holdRows(held, now))).toEqual(drawn(held));
		},
	);

	it("keeps a newer session out of the bottom of its project, and a deleted one's place empty, until the aim ends", () => {
		const cells: Cell[] = [
			{ folder: "app", holder: "none", origin: "person", path: "/s/alpha" },
			{ folder: "app", holder: "none", origin: "person", path: "/s/bravo" },
		];
		const shown = sidebarRows(world(cells));
		const now = sidebarRows(
			world([cells[1] as Cell, { folder: "app", holder: "working", origin: "person", path: "/s/zulu" }]),
		);
		const app = (rows: SidebarRows) =>
			rows.groups
				.find(group => group.cwd === APP)
				?.sessions.map(row => `${row.path}${row.departed ? " (empty)" : ""}`);
		expect(app(now)).toEqual([BOSS, "/s/bravo", "/s/zulu"]);
		const held = holdRows(shown, now);
		expect(app(held)).toEqual(app(shown)?.map(row => (row === "/s/alpha" ? "/s/alpha (empty)" : row)));
		expect(rowsWaiting(held, now)).toBe(1);
	});
});

// The owner's decision, 24 Nov 2026: every session list reads oldest first, so a new session lands at the bottom.
describe("every session list reads oldest first", () => {
	const row = (path: string, cwd: string, minute: number): SessionInfo => {
		const at = new Date(Date.UTC(2026, 10, 24) + minute * 60_000).toISOString();
		return {
			path,
			id: path,
			title: path,
			cwd,
			created: at,
			modified: at,
			messageCount: 3,
			size: 1,
			status: "complete",
			firstMessage: "hello",
			openedBySession: null,
		};
	};
	const app = (rows: SidebarRows) =>
		rows.groups.find(group => group.cwd === APP)?.sessions.map(session => session.path);
	const chats = (rows: SidebarRows) => rows.chats.map(session => session.path);

	it("puts a new session last in a list nobody ordered and in one the person ordered, under the pins", () => {
		const base = world([]);
		const sessions = [
			row("/s/new", APP, 9),
			row("/s/a", APP, 1),
			row("/s/b", APP, 2),
			row("/c/new", FOLDERS.chat, 9),
			row("/c/a", FOLDERS.chat, 1),
			row("/c/b", FOLDERS.chat, 2),
		];
		const unordered = sidebarRows({ ...base, sessions });
		expect(app(unordered)).toEqual(["/s/a", "/s/b", "/s/new"]);
		expect(chats(unordered)).toEqual(["/c/a", "/c/b", "/c/new"]);

		const byHand = new Map([
			[APP, ["/s/b", "/s/a"]],
			[CHATS_ORDER_KEY, ["/c/b", "/c/a"]],
		]);
		const order = { ...base.order, sessionOrder: (list: string) => byHand.get(list) };
		const ordered = sidebarRows({ ...base, sessions, order });
		expect(app(ordered)).toEqual(["/s/b", "/s/a", "/s/new"]);
		expect(chats(ordered)).toEqual(["/c/b", "/c/a", "/c/new"]);

		const pinned = sidebarRows({ ...base, sessions, order: { ...order, pinnedSessions: ["/s/a"] } });
		expect(app(pinned)).toEqual(["/s/a", "/s/b", "/s/new"]);
	});
});

describe("the person's sort and Hide sleeping", () => {
	const DAY = Date.UTC(2026, 10, 24);
	// Made at `made` minutes, last active at `active` minutes past midnight.
	const row = (path: string, title: string, made: number, active: number): SessionInfo => ({
		path,
		id: path,
		title,
		cwd: APP,
		created: new Date(DAY + made * 60_000).toISOString(),
		modified: new Date(DAY + active * 60_000).toISOString(),
		messageCount: 3,
		size: 1,
		status: "complete",
		firstMessage: "hello",
		openedBySession: null,
	});
	const sessions = [
		row("/s/old", "Bravo", 0, 10),
		row("/s/busy", "Charlie", 1, 20),
		row("/s/asks", "alpha", 2, 30),
		row("/s/fresh", "Delta", 3, 240),
	];
	const activity: Record<string, RowActivity> = { "/s/busy": "working", "/s/asks": "waiting" };
	const app = (rows: SidebarRows) => rows.groups.find(group => group.cwd === APP);
	const rowsWith = (order: Partial<RowOrder>, facts: Partial<SidebarFacts> = {}) => {
		const base = world([]);
		return sidebarRows({
			...base,
			sessions,
			activity: session => activity[session.path] ?? null,
			order: { ...base.order, pinnedSessions: [], ...order },
			...facts,
		});
	};

	it("keeps the person's order by default and sorts below the pins otherwise", () => {
		const sorted = (order: Partial<RowOrder>) => app(rowsWith(order))?.sessions.map(session => session.path);
		expect(sorted({})).toEqual(["/s/old", "/s/busy", "/s/asks", "/s/fresh"]);
		expect(sorted({ sort: "recent" })).toEqual(["/s/fresh", "/s/asks", "/s/busy", "/s/old"]);
		expect(sorted({ sort: "name" })).toEqual(["/s/asks", "/s/old", "/s/busy", "/s/fresh"]);
		expect(sorted({ sort: "smart" })).toEqual(["/s/asks", "/s/busy", "/s/fresh", "/s/old"]);
		expect(sorted({ sort: "recent", pinnedSessions: ["/s/old"] })).toEqual([
			"/s/old",
			"/s/fresh",
			"/s/asks",
			"/s/busy",
		]);
	});

	it("folds only rows idle past the threshold that nothing keeps awake, and none under a filter", () => {
		const now = DAY + 240 * 60_000;
		const sleeping = (order: Partial<RowOrder>, facts: Partial<SidebarFacts> = {}) =>
			app(rowsWith(order, { now, ...facts }))?.sleeping;
		expect(sleeping({})).toEqual([]);
		// Waiting and working rows stay; so does the fresh one.
		expect(sleeping({ hideSleeping: true })).toEqual(["/s/old"]);
		expect(sleeping({ hideSleeping: true, pinnedSessions: ["/s/old"] })).toEqual([]);
		expect(sleeping({ hideSleeping: true }, { current: session => session.path === "/s/old" })).toEqual([]);
		const base = world([]);
		const tab = { id: "t", sessionPath: "/s/old", cwd: APP, kind: "agent" as const, title: null, status: "ready" };
		expect(
			sleeping({ hideSleeping: true }, { tabs: [...base.tabs, { ...tab, seenAt: new Date(DAY).toISOString() }] }),
		).toEqual([]);
		// Just inside the threshold it is still awake.
		expect(sleeping({ hideSleeping: true }, { now: DAY + 10 * 60_000 + SESSION_SLEEP_AFTER_MS })).toEqual([]);
		expect(sleeping({ hideSleeping: true }, { query: "a" })).toEqual([]);
	});
});

describe("project groups", () => {
	it("lists a group's projects together where its first project stands, each in its own order", () => {
		const base = world([]);
		const rows = sidebarRows({
			...base,
			projects: ["/p/a", "/p/b", "/p/c", "/p/d"].map((path, index) => ({ path, addedAt: 10 - index })),
			order: {
				...base.order,
				groupOrder: ["/p/a", "/p/b", "/p/c", "/p/d"],
				projectGroup: cwd => (cwd === "/p/b" || cwd === "/p/d" ? "Clients" : undefined),
			},
		});
		const shown = rows.allGroups.filter(group => group.cwd.startsWith("/p/"));
		expect(shown.map(group => [group.cwd, group.section])).toEqual([
			["/p/a", undefined],
			["/p/b", "Clients"],
			["/p/d", "Clients"],
			["/p/c", undefined],
		]);
		expect(rows.groups.map(group => group.cwd)).toEqual(rows.allGroups.map(group => group.cwd));
	});
});

describe("a parent the person gave", () => {
	const session = (path: string, created: string) => ({ path, id: path, title: path, created });
	const sessions = [session("/s/a", "2026-01-01"), session("/s/b", "2026-01-02"), session("/s/c", "2026-01-03")];

	it('nests a session under the parent chosen, over what a record names, and `""` lifts it out', () => {
		const recorded = new Map([["/s/c", "/s/a"]]);
		expect(openerOfSessions([], sessions, recorded)).toEqual(new Map([["/s/c", "/s/a"]]));
		expect(openerOfSessions([], sessions, recorded, new Map([["/s/c", "/s/b"]]))).toEqual(
			new Map([["/s/c", "/s/b"]]),
		);
		expect(openerOfSessions([], sessions, recorded, new Map([["/s/c", ""]]))).toEqual(new Map());
	});

	it("nests nothing under a parent that is gone, and a chain still nests under its first", () => {
		expect(openerOfSessions([], sessions, new Map(), new Map([["/s/c", "/s/gone"]]))).toEqual(new Map());
		const chain = new Map([
			["/s/b", "/s/a"],
			["/s/c", "/s/b"],
		]);
		expect(openerOfSessions([], sessions, new Map(), chain)).toEqual(
			new Map([
				["/s/b", "/s/a"],
				["/s/c", "/s/a"],
			]),
		);
	});
});

describe("sameSessionPath, findSessionTab and tabOfRow path aliases", () => {
	it("keeps the first non-ghost tab at each priority and uses the paired host's spelling", () => {
		const byRow = indexRowTabs(
			[
				{ id: "ghost", ghost: true, sessionPath: "ref" },
				{ id: "id", sessionId: "s" },
				{ id: "file", sessionPath: "\\\\host\\share\\one" },
				{ id: "alias", sessionPath: "//host/share/one" },
				{ id: "live" },
				{ id: "ref", sessionPath: "ref" },
				{ id: "other", sessionPath: "view", backend: { kind: "cli", provider: "other" } },
				{ id: "view", sessionPath: "view", backend: { kind: "cli", provider: "provider" } },
				{ id: "owner" },
			],
			{ windows: true },
		);
		const row = { id: "s", path: "//HOST/share/one" };
		expect(byRow({ ...row, path: "other" })?.id).toBe("id");
		expect(byRow(row)?.id).toBe("file");
		const live = { ...row, liveTabId: "live" };
		expect(byRow(live)?.id).toBe("live");
		const ref = { ...live, sessionRef: "ref" };
		expect(byRow(ref)?.id).toBe("ref");
		const owner = { ...ref, viewPath: "view", backendKind: "provider", ownerTabId: "owner" };
		expect(byRow({ ...owner, device: "remote" })?.id).toBe("view");
		expect(byRow(owner)?.id).toBe("owner");
	});

	it("selects a row by last run's picture of its tab only while no tab holds it", () => {
		const row = { id: "s", path: "/s/one" };
		const ghost = { id: "ghost", ghost: true, sessionPath: "/s/one", sessionId: "s" };
		const shown = (tabs: { id: string; ghost?: boolean; sessionPath?: string; sessionId?: string }[]) => {
			const held = indexRowTabs(tabs);
			return { held: held(row)?.id, shown: indexShownTabs(tabs, held)(row)?.id };
		};
		expect(shown([ghost])).toEqual({ held: undefined, shown: "ghost" });
		expect(shown([ghost, { id: "live", sessionPath: "/s/one" }])).toEqual({ held: "live", shown: "live" });
		expect(shown([{ ...ghost, sessionPath: "/s/two", sessionId: "t" }])).toEqual({
			held: undefined,
			shown: undefined,
		});
	});

	it("matches macOS /private aliases and single-dot segments while keeping POSIX case-sensitive", () => {
		expect(sameSessionPath("/var/folders/a/s.jsonl", "/private/var/folders/a/s.jsonl")).toBe(true);
		expect(sameSessionPath("/tmp/./y/s.jsonl", "/private/tmp/y/s.jsonl")).toBe(true);
		expect(sameSessionPath("/etc/app/s.jsonl", "/private/etc/app/s.jsonl")).toBe(true);
		expect(sameSessionPath("/Users/Alice/s.jsonl", "/Users/alice/s.jsonl")).toBe(false);
	});

	it("never lexically collapses .. segments across symlinks", () => {
		expect(sameSessionPath("/symlink/../other.jsonl", "/other.jsonl")).toBe(false);
		expect(sameSessionPath("/tmp/symlink/../other.jsonl", "/private/tmp/other.jsonl")).toBe(false);
		expect(sameSessionPath("/private/tmp/../other.jsonl", "/other.jsonl")).toBe(false);
		expect(sameSessionPath("C:\\symlink\\..\\other.jsonl", "C:\\other.jsonl")).toBe(false);
		// Exact identical string still matches itself.
		expect(sameSessionPath("/symlink/../other.jsonl", "/symlink/../other.jsonl")).toBe(true);
	});

	it("keeps POSIX //server/share distinct from Windows UNC, while matching them on Windows hosts", () => {
		// On POSIX hosts, `//server/share` is NOT a Windows UNC path and does NOT collapse to `/server/share`.
		expect(sameSessionPath("//server/share/dir/s.jsonl", "\\\\server\\share\\dir\\s.jsonl", { windows: false })).toBe(
			false,
		);
		expect(sameSessionPath("//server/share/dir/s.jsonl", "/server/share/dir/s.jsonl", { windows: false })).toBe(
			false,
		);
		expect(sameSessionPath("//server/share/./dir//s.jsonl", "//server/share/dir/s.jsonl", { windows: false })).toBe(
			true,
		);
		// POSIX 3+ leading slashes collapse to a single root slash.
		expect(sameSessionPath("///server/share/s.jsonl", "/server/share/s.jsonl", { windows: false })).toBe(true);

		// On Windows hosts, forward-slash UNC `//srv/Share/...` matches backslash UNC `\\srv\Share\...` and `\\?\UNC\...`.
		expect(sameSessionPath("//srv/Share/dir/s.jsonl", "\\\\SRV\\share\\dir\\s.jsonl", { windows: true })).toBe(true);
		expect(
			sameSessionPath("//srv/Share/dir/s.jsonl", "\\\\?\\UNC\\srv\\share\\dir\\s.jsonl", { windows: true }),
		).toBe(true);
		expect(sameSessionPath("//?/UNC/srv/Share/dir/s.jsonl", "\\\\srv\\share\\dir\\s.jsonl", { windows: true })).toBe(
			true,
		);
		// Even on Windows hosts, `..` is never lexically collapsed across symlinks.
		expect(sameSessionPath("//srv/Share/link/../other.jsonl", "\\\\srv\\share\\other.jsonl", { windows: true })).toBe(
			false,
		);
	});

	it("matches Windows drive/path case, slash direction, verbatim prefixes and UNC paths", () => {
		expect(sameSessionPath("C:\\Users\\Alice\\.omp\\s.jsonl", "c:/users/alice/.omp/s.jsonl")).toBe(true);
		expect(sameSessionPath("\\\\?\\C:\\Users\\Alice\\s.jsonl", "c:\\Users\\Alice\\s.jsonl")).toBe(true);
		expect(sameSessionPath("\\\\?\\UNC\\srv\\Share\\dir\\s.jsonl", "\\\\SRV\\share/dir/s.jsonl")).toBe(true);
		expect(sameSessionPath("C:\\Users\\Alice\\a.jsonl", "C:\\Users\\Alice\\b.jsonl")).toBe(false);
	});

	it("finds live tabs via tabOfRow and findSessionTab across aliases while excluding ghost tabs", () => {
		const tabs = [
			{ id: "t-win", sessionPath: "C:\\Users\\Alice\\.omp\\chat.jsonl", device: undefined },
			{ id: "t-mac", sessionPath: "/private/var/folders/x/chat.jsonl", device: undefined },
			{
				id: "t-ghost",
				sessionPath: "/var/folders/y/ghost.jsonl",
				sessionId: "id-ghost",
				device: undefined,
				ghost: true,
			},
		];
		expect(tabOfRow(tabs, { id: "id-1", path: "c:/users/alice/.omp/chat.jsonl" })?.id).toBe("t-win");
		expect(tabOfRow(tabs, { id: "id-2", path: "/var/folders/x/chat.jsonl" })?.id).toBe("t-mac");
		expect(
			tabOfRow(tabs, { id: "id-ghost", path: "/var/folders/y/ghost.jsonl", liveTabId: "t-ghost" }),
		).toBeUndefined();
		expect(findSessionTab(tabs, "c:\\users\\alice\\.omp\\chat.jsonl")?.id).toBe("t-win");
		expect(findSessionTab(tabs, "/var/folders/x/chat.jsonl")?.id).toBe("t-mac");
		expect(findSessionTab(tabs, "/var/folders/y/ghost.jsonl")).toBeUndefined();
	});

	it("threads Windows host platform into familyRows / openerOfSessions so a macOS viewer keeps UNC child rows nested under their parent", () => {
		const parentPath = "\\\\SRV\\share\\sessions\\parent.jsonl";
		const childPath = "\\\\SRV\\share\\sessions\\child.jsonl";
		const repo = "\\\\SRV\\share\\repo";
		const row = (path: string, id: string, created: string, openedBySession?: string): SessionInfo => ({
			path,
			id,
			cwd: repo,
			title: id,
			created,
			modified: created,
			messageCount: 2,
			size: 100,
			status: "complete",
			firstMessage: "hi",
			...(openedBySession ? { openedBySession } : {}),
		});
		const winFacts: SidebarFacts = {
			...world([]),
			sessions: [
				row(parentPath, "s-parent", "2026-10-01T00:00:00Z"),
				row(childPath, "s-child", "2026-10-01T00:01:00Z", "//srv/Share/sessions/parent.jsonl"),
			],
			tabs: [
				{
					id: "t-parent",
					cwd: repo,
					kind: "agent",
					title: null,
					status: "ready",
					seenAt: "2026-10-01T00:00:00Z",
					sessionPath: parentPath,
					sessionId: "s-parent",
				},
				{
					id: "t-child",
					cwd: repo,
					kind: "agent",
					title: null,
					status: "ready",
					seenAt: "2026-10-01T00:01:00Z",
					sessionPath: childPath,
					sessionId: "s-child",
					openedBySession: "//srv/Share/sessions/parent.jsonl",
				},
			],
			folder: () => ({ project: repo, gone: false }),
			pathOptions: { windows: true },
		};
		const { rows: winRows } = familyRows(winFacts, []);
		expect(winRows.rootOf.get(childPath)).toBe(parentPath);
		expect(winRows.children.get(parentPath)?.map(entry => entry.path)).toEqual([childPath]);

		// On a POSIX host (`windows: false`), `//srv/Share/...` MUST NOT match `\\SRV\share\...`.
		const { rows: posixRows } = familyRows({ ...winFacts, pathOptions: { windows: false } }, []);
		expect(posixRows.rootOf.get(childPath)).toBeUndefined();

		// Manually assigned `chosenParents` with Windows UNC slash aliases resolves both child and parent,
		// while an explicit empty parent (`""`) still lifts the aliased child out of automatic nesting.
		const manualWin = familyRows(
			{
				...winFacts,
				order: {
					...winFacts.order,
					sessionParents: { "//srv/Share/sessions/child.jsonl": "//srv/Share/sessions/parent.jsonl" },
				},
			},
			[],
		);
		expect(manualWin.rows.rootOf.get(childPath)).toBe(parentPath);

		const liftedWin = familyRows(
			{
				...winFacts,
				order: {
					...winFacts.order,
					sessionParents: { "//srv/Share/sessions/child.jsonl": "" },
				},
			},
			[],
		);
		expect(liftedWin.rows.rootOf.get(childPath)).toBeUndefined();

		// A forward-slash parent assignment followed by a backslash unset (`""`) clears the earlier entry.
		const setThenUnsetWin = familyRows(
			{
				...winFacts,
				order: {
					...winFacts.order,
					sessionParents: {
						"//srv/Share/sessions/child.jsonl": "//srv/Share/sessions/parent.jsonl",
						[childPath]: "",
					},
				},
			},
			[],
		);
		expect(setThenUnsetWin.rows.rootOf.get(childPath)).toBeUndefined();
	});
});

// The owner's report (#182, 9 Dec 2026): workers whose worktrees had landed and been removed (`agent-32822818`, …) each
// stood as a top-level project folder of the Mac's section. Their folders had left the computer's `worktrees` map, so
// nothing named the project they were cut from, and a viewer that still listed a row there (or a list that said
// nothing of the folder) made the folder its own group. The same `sidebarRows` draws the local sidebar and a paired
// device's section, so both are held here.
describe("a removed Momo worktree whose computer names no project for it (#182)", () => {
	const MOMO = "/Volumes/BACKUP/github/momo";
	const WT = "/Users/kim/momo/workspaces/momo/agent-32822818";
	const OTHER = "/Users/kim/momo/workspaces/momo/agent-ff497e50";
	const worker = (path: string, cwd: string): SessionInfo => ({
		...world([{ folder: "app", holder: "none", origin: "person", path }]).sessions[1]!,
		cwd,
		title: "Merged worker",
	});
	const removedWorld = (
		over: Partial<SidebarFacts> & { gone?: boolean } = {},
		sessions: SessionInfo[] = [worker("/s/w1", WT), worker("/s/w2", OTHER)],
	): SidebarFacts => {
		const { gone = true, ...rest } = over;
		const base = world([]);
		return {
			...base,
			sessions,
			projects: [{ path: MOMO, addedAt: 1 }],
			removed: [],
			// Dropped from `worktrees`: no project, and `gone` as the local sidebar or the host's list says (or not at all).
			folder: () => ({ gone }),
			...rest,
		};
	};
	const groupKeys = (rows: SidebarRows) => rows.allGroups.map(group => group.cwd);

	it.each([
		["the computer says gone", true],
		["nothing says gone (a paired host's list dropped the folder)", false],
	])("makes no top-level group of it when %s, and lists none of its sessions", (_case, gone) => {
		const rows = sidebarRows(removedWorld({ gone }));
		expect(groupKeys(rows)).toEqual([MOMO]);
		expect(placements(rows).get("/s/w1")).toBeUndefined();
		expect(placements(rows).get("/s/w2")).toBeUndefined();
		expect(rows.folderMissing.size).toBe(0);
	});

	it("lists a session of it a tab still uses under the project its `<repo>` folder names", () => {
		for (const gone of [true, false]) {
			const rows = sidebarRows(removedWorld({ gone, usedThere: new Set(["/s/w1"]) }));
			expect(groupKeys(rows)).toEqual([MOMO]);
			expect(placements(rows).get("/s/w1")).toEqual([`group:${MOMO}`]);
			expect(placements(rows).get("/s/w2")).toBeUndefined();
		}
	});

	it("reads a `<repo>-<hash7>` folder as that repository's, and an ambiguous name as none", () => {
		const hashed = "/Users/kim/momo/workspaces/momo-1a2b3c4/agent-32822818";
		const used = { usedThere: new Set(["/s/w1"]) };
		const one = sidebarRows(removedWorld(used, [worker("/s/w1", hashed)]));
		expect(placements(one).get("/s/w1")).toEqual([`group:${MOMO}`]);
		const twice = sidebarRows(
			removedWorld(
				{
					...used,
					projects: [
						{ path: MOMO, addedAt: 1 },
						{ path: "/Users/kim/forks/momo", addedAt: 2 },
					],
				},
				[worker("/s/w1", WT)],
			),
		);
		// No project to place it under: still never a folder of its own.
		expect(groupKeys(twice)).not.toContain(WT);
		expect(placements(twice).get("/s/w1")).toBeUndefined();
	});

	it("is never a group with no listed project of its repository, whoever holds the session", () => {
		for (const gone of [true, false]) {
			const rows = sidebarRows(removedWorld({ gone, projects: [], usedThere: new Set(["/s/w1", "/s/w2"]) }));
			expect(groupKeys(rows)).toEqual([]);
		}
	});

	it("opens no group for an empty tab there, nor for the folder left on the project list", () => {
		const base = removedWorld();
		const tab: RowTab = {
			id: "t:new",
			cwd: WT,
			kind: "agent",
			title: null,
			status: "ready",
			unstarted: true,
			seenAt: "2026-12-09T00:00:00Z",
		};
		const rows = sidebarRows({
			...base,
			tabs: [tab],
			projects: [...base.projects, { path: OTHER, addedAt: 2, missing: true }],
		});
		expect(groupKeys(rows)).toEqual([MOMO]);
	});

	it("keeps a session of it an opener's row lists under that opener, and only there", () => {
		// Git has not answered for a child's live worktree yet: its opener's family still lists it.
		const kid = { ...worker("/s/w1", WT), openedBySession: BOSS };
		const rows = sidebarRows(
			removedWorld({ gone: false, sessions: [...world([]).sessions, kid], usedThere: new Set() }),
		);
		expect(placements(rows).get("/s/w1")).toEqual(["child"]);
		expect(groupKeys(rows)).not.toContain(WT);
	});

	it("still lists a live worktree's sessions under the project its computer names", () => {
		const rows = sidebarRows(removedWorld({ folder: () => ({ project: MOMO, kind: "agent", gone: false }) }));
		expect(groupKeys(rows)).toEqual([MOMO]);
		expect(placements(rows).get("/s/w1")).toEqual([`folded:${MOMO}`]);
	});
});
