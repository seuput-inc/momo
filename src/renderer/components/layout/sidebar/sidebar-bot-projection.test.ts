/** A bot worker stays in its own project on the host and paired viewers, even with Home open (#163, #179). */
import { describe, expect, it } from "vitest";
import { parseClosedChildren } from "../../../../shared/agent-control";
import { botRowOwners } from "../../../../shared/bot-row-owners";
import type { Bot } from "../../../../shared/bots";
import type { SessionInfo } from "../../../../shared/ipc-types";
import { sessionPathOptionsForPlatform } from "../../../../shared/session-path-match";
import { filterSidebarRows, type RowTab, type SidebarFacts, sidebarRows } from "../../../../shared/sidebar-rows";
import { sessionDisplayTitle, sessionHasContent } from "../../../lib/session-title";
import { reportLatency } from "../../../test-support/interaction-latency";

const HOST = "macbook";
const HOME = "/Users/seuput";
const BOTS_ROOT = `${HOME}/.momo/bots`;
const BOT_FOLDER = `${BOTS_ROOT}/유유`;
const PROJECT = `${HOME}/code/seuoffice`;
const WORKTREE = `${HOME}/momo/workspaces/seuoffice/agent-6887a035`;

const info = (path: string, cwd: string, over: Partial<SessionInfo> = {}): SessionInfo => ({
	path,
	id: path,
	title: path.split("/").pop() ?? path,
	cwd,
	created: "2026-12-08T07:00:00.000Z",
	modified: "2026-12-08T07:00:00.000Z",
	messageCount: 2,
	size: 10,
	status: "complete",
	firstMessage: "hi",
	...over,
});

const home = info(`${HOME}/.omp/agent/sessions/yuyu-home.jsonl`, BOT_FOLDER, {
	modified: "2026-12-08T06:00:00.000Z",
});
const opener = info(`${HOME}/.omp/agent/sessions/yuyu-2.jsonl`, BOT_FOLDER, { modified: "2026-12-08T07:30:00.000Z" });
// The delegated Claude Code worker as the owner catalog lists it: a journal, no message of omp's, running.
const worker = info("momo-journal:claude_code:cli-claude_code-d8b8a2be", WORKTREE, {
	title: "seuoffice",
	messageCount: 0,
	firstMessage: "",
	status: "unknown",
	ownerStatus: "running",
	modified: "2026-12-08T07:47:41.166Z",
});
const human = info(`${HOME}/.omp/agent/sessions/human.jsonl`, PROJECT);

const yuyu = (device?: string): Bot => ({
	id: "yuyu",
	name: "유유",
	folder: BOT_FOLDER,
	...(device ? { device } : {}),
	home: home.path,
	sessions: [opener.path],
	workers: [
		{
			session: worker.path,
			openedBySession: opener.path,
			cwd: WORKTREE,
			title: "seuoffice",
			state: "working",
			branch: "agent-6887a035",
			since: worker.created,
		},
	],
	paused: false,
	model: null,
	autoApprove: false,
	reach: [],
	staleDays: 7,
	createdAt: "2026-12-01T00:00:00.000Z",
});

type Viewer = "local-mac" | "remote-mac" | "remote-windows";

/** What each viewer gathers of the MacBook's sessions, as `Sidebar.tsx` and `SidebarDevices.tsx` do, then projects. */
function project(viewer: Viewer, overrides: Partial<SidebarFacts> = {}) {
	const remote = viewer !== "local-mac";
	// The host is the MacBook for all three: a paired viewer reads its rows by the host's path rules.
	const options = remote ? sessionPathOptionsForPlatform("darwin") : undefined;
	const bot = yuyu(remote ? HOST : undefined);
	// The host says who opened each row (its records and its bots' workers); a device's rows carry the host's id.
	const sessions: SessionInfo[] = [home, opener, worker, human].map(row => ({
		...row,
		openedBySession: row === worker ? opener.path : null,
		...(remote ? { device: HOST, ...(row === opener ? { heldOnHost: true as const } : {}) } : {}),
	}));
	// The MacBook's own window holds the bot chat's tab; a paired viewer holds none.
	const tabs: RowTab[] = remote
		? []
		: [
				{
					id: "t-opener",
					sessionPath: opener.path,
					sessionId: opener.id,
					cwd: BOT_FOLDER,
					kind: "agent",
					title: null,
					status: "ready",
					seenAt: opener.created,
				},
			];
	const owners = botRowOwners([bot], options);
	const facts: SidebarFacts = {
		sessions,
		tabs,
		usedThere: new Set(),
		closed: new Set(),
		botWorkers: new Set([worker.path]),
		botRows: owners,
		botsRoot: BOTS_ROOT,
		projects: [{ path: PROJECT, addedAt: 1 }],
		removed: [],
		folder: cwd => ({ ...(cwd === WORKTREE ? { project: PROJECT, kind: "agent" as const } : {}), gone: false }),
		workspace: null,
		titleOf: row => sessionDisplayTitle(row, ""),
		hasContent: sessionHasContent,
		archived: new Set(),
		nested: new Set(),
		order: { pinnedSessions: [], pinnedGroups: [], groupOrder: [], sessionOrder: () => undefined },
		query: "",
		nameOf: key => key,
		...(options ? { pathOptions: options } : {}),
	};
	return sidebarRows({ ...facts, ...overrides });
}

const VIEWERS: Viewer[] = ["local-mac", "remote-mac", "remote-windows"];

describe.each(VIEWERS)("finished workers on %s", viewer => {
	it("keeps archived workers restorable without an empty temporary folder", () => {
		const native = info(worker.path, "/private/tmp", {
			catalogHistory: true,
			messageCount: 0,
			firstMessage: "",
			title: "",
			status: "unknown",
		});
		const saved = info("/s/check.jsonl", "/private/tmp", { id: "check" });
		const sessions = [native, saved, human];
		const archived = new Set(sessions.map(s => s.id));
		const rows = project(viewer, { sessions, archived });
		expect(rows.groups.map(group => group.cwd)).toEqual([PROJECT]);
		expect(rows.archived.map(row => row.id).sort()).toEqual([...archived].sort());
		archived.delete(saved.id);
		const restored = project(viewer, { sessions, archived });
		expect(restored.groups.find(group => group.cwd === saved.cwd)?.sessions).toEqual([saved]);
	});

	it("keeps 743 conversations searchable after 13 of 99 tabs close and after reload", () => {
		const sessions = Array.from({ length: 743 }, (_, i) =>
			info(`/s/${i}.jsonl`, PROJECT, {
				title: i < 13 ? `Finished review ${i}` : `Session ${i}`,
				...(viewer === "local-mac" ? {} : { device: HOST }),
			}),
		);
		const workers = sessions.slice(0, 43);
		const targets = workers.slice(0, 13);
		const botWorkers = new Set(workers.map(s => s.path));
		const tabs: RowTab[] = sessions.slice(0, 99).map((s, i) => ({
			id: `t${i}`,
			sessionPath: s.path,
			sessionId: s.id,
			cwd: PROJECT,
			kind: "agent",
			title: s.title,
			status: i < 12 ? "asleep" : "ready",
			seenAt: s.created,
		}));
		const records = targets.map(s => ({
			path: s.path,
			openedBySession: home.path,
			closedAt: Date.parse(s.modified) + 1,
		}));
		const paths = targets.map(s => s.path).sort();
		const visible = (rows: ReturnType<typeof project>) => rows.groups.flatMap(g => g.sessions).map(s => s.path);
		const before = project(viewer, { sessions, tabs, botWorkers });
		expect(visible(before).filter(path => paths.includes(path))).toHaveLength(13);
		for (const saved of [records, parseClosedChildren(JSON.parse(JSON.stringify(records)))]) {
			const closed = new Set(saved.map(r => r.path));
			const catalog = sessions.map(s => (closed.has(s.path) ? { ...s, autoClosedChild: true } : s));
			const open = tabs.slice(13);
			expect(open).toHaveLength(86);
			const rows = project(viewer, { sessions: catalog, tabs: open, closed, botWorkers });
			expect(visible(rows)).toHaveLength(730);
			expect(visible(rows).filter(path => paths.includes(path))).toEqual([]);
			expect(rows.groups.flatMap(g => g.folded)).toEqual([]);
			expect(rows.listed).toHaveLength(743);
			const matches = filterSidebarRows(rows, "finished review", {
				titleOf: s => s.title ?? "",
				nameOf: key => key,
			});
			expect(visible(matches).sort()).toEqual(paths);
		}
	});

	it("requires a clean auto-close and keeps held, resumed, person-closed and problem sessions", () => {
		const clean = info(worker.path, PROJECT, {
			autoClosedChild: true,
			...(viewer === "local-mac" ? {} : { device: HOST }),
		});
		const listed = (fields: Partial<SessionInfo>, overrides: Partial<SidebarFacts> = {}) =>
			project(viewer, { sessions: [{ ...clean, ...fields }], closed: new Set([clean.path]), ...overrides })
				.groups.flatMap(group => group.sessions)
				.map(row => row.path);
		expect(listed({})).toEqual([]);
		expect(listed({ status: "unknown", catalogHistory: true })).toEqual([]);
		expect(listed({ autoClosedChild: undefined, openedBySession: opener.path })).toEqual(
			viewer === "local-mac" ? [] : [clean.path],
		);
		expect(listed({}, { workerReview: () => true })).toEqual([clean.path]);
		expect(listed({ cwd: WORKTREE })).toEqual([clean.path]);
		for (const fields of [
			{ personClosedChild: true },
			{ autoClosedChild: false },
			{ childProblem: "failed" },
			{ childProblem: "unmerged" },
			{ status: "error" },
			{ status: "aborted" },
			{ status: "interrupted" },
			{ status: "pending" },
			{ heldOnHost: true },
			{ ownerStatus: "running" },
			{ restoredFamily: null },
		] as const)
			expect(listed(fields)).toEqual([clean.path]);
		expect(listed({}, { usedThere: new Set([clean.path]) })).toEqual([clean.path]);
		expect(listed({}, { activity: () => "waiting" })).toEqual([clean.path]);
		expect(
			listed(
				{},
				{
					tabs: [
						{
							id: "reopened",
							sessionPath: clean.path,
							sessionId: clean.id,
							cwd: PROJECT,
							kind: "agent",
							title: null,
							status: "asleep",
							seenAt: clean.created,
						},
					],
				},
			),
		).toEqual([clean.path]);
		expect(listed({ autoClosedChild: undefined }, { closed: new Set() })).toEqual([clean.path]);
	});
});

describe("one projection of a computer's sidebar for every viewer (#163)", () => {
	it.each(VIEWERS)("keeps the worker visible once in its worktree's project on %s", viewer => {
		const rows = project(viewer);
		expect(rows.groups.map(group => group.cwd)).toEqual([PROJECT]);
		expect(rows.groups[0]?.sessions.map(row => row.path)).toEqual([human.path, worker.path]);
		expect(rows.rootOf.has(worker.path)).toBe(false);
		expect(rows.botSessions.get(BOT_FOLDER)?.map(row => row.path)).toEqual([home.path, opener.path]);
		expect(project(viewer, { query: "seuoffice" }).groups[0]?.sessions.map(row => row.path)).toContain(worker.path);
		expect(project(viewer, { query: "yuyu-2" }).groups).toEqual([]);
	});

	it.each(VIEWERS)("keeps archived bot files, aliases and empty bot projects out of the lists on %s", viewer => {
		const old = info("/s/old.jsonl", PROJECT);
		const journal = info("momo-journal:bot", PROJECT, { viewPath: home.path });
		const inside = info("/s/inside", `${BOT_FOLDER}/notes`);
		const rows = project(viewer, {
			botRows: botRowOwners([{ ...yuyu(), sessionAliases: { [old.path]: home.path } }]),
			sessions: [home, old, journal, inside, human],
			archived: new Set([old.id, home.id, inside.id, human.id]),
			projects: [{ path: BOT_FOLDER, addedAt: 1 }],
		});
		expect(rows.archived.map(row => row.path)).toEqual([human.path]);
		expect(rows.groups).toEqual([]);
		expect(rows.chats).toEqual([]);
		expect(rows.botSessions.get(BOT_FOLDER)?.map(row => row.path)).toContain(journal.path);
	});
});

/**
 * #179: the MacBook's `seuoffice` is a removed project, and its bot 유유 runs two workers there (`heldOnHost`, opened
 * by the bot's Home). The Windows desktop had 유유's Home open in a tab: that tab made a row of the Home, the workers
 * nested under it, and the removed project dropped them, though the Bots section (유유 folded) drew them nowhere: the
 * MacBook's section read "no sessions yet" there while the Mac mini, with no such tab, listed both.
 */
describe("a removed project's running bot workers on every viewer (#179)", () => {
	const REMOVED = `${HOME}/Desktop/GitHub/seuoffice`;
	// The Home as a native session: its file is its id, the workers name it by that.
	const HOME_ID = "a82b4cb7-69ab-4e91-a71e-fd86576ddcea";
	const workers = ["w1", "w2"].map(id =>
		info(`momo-journal:claude_code:cli-claude_code-${id}`, REMOVED, {
			title: `seuoffice ${id}`,
			messageCount: 0,
			firstMessage: "",
			status: "unknown",
			ownerStatus: "running",
		}),
	);
	const homeRow = info(HOME_ID, BOT_FOLDER, { id: HOME_ID, modified: "2026-12-08T06:00:00.000Z" });

	const bot = (device?: string): Bot => ({
		...yuyu(device),
		home: HOME_ID,
		sessions: [],
		workers: workers.map(row => ({
			session: row.path,
			openedBySession: HOME_ID,
			cwd: REMOVED,
			title: row.title ?? "",
			state: "working" as const,
			branch: null,
			since: row.created,
		})),
	});

	type Viewer179 = "desktop" | "mac-mini" | "macbook";

	/**
	 * What one viewer draws of the MacBook: `homeTab` puts 유유's Home in a tab of the viewer's; `homeListed` has the
	 * host's index list the Home (else only a tab makes a row of it).
	 */
	function draw179(viewer: Viewer179, { homeTab, homeListed }: { homeTab: boolean; homeListed: boolean }) {
		const remote = viewer !== "macbook";
		const options = remote ? sessionPathOptionsForPlatform("darwin") : undefined;
		const host = bot(remote ? HOST : undefined);
		const sessions: SessionInfo[] = [...(homeListed ? [homeRow] : []), ...workers].map(row => ({
			...row,
			openedBySession: row === homeRow ? null : HOME_ID,
			...(row === homeRow ? {} : { heldOnHost: true as const }),
			...(remote ? { device: HOST } : {}),
		}));
		const tabs: RowTab[] = homeTab
			? [
					{
						id: "t-home",
						sessionPath: HOME_ID,
						sessionId: HOME_ID,
						cwd: BOT_FOLDER,
						kind: "agent",
						title: "Home",
						status: "ready",
						seenAt: homeRow.created,
						...(remote ? { device: HOST } : {}),
					},
				]
			: [];
		const owners = botRowOwners([host], options);
		const facts: SidebarFacts = {
			ownerCatalog: true,
			sessions,
			tabs,
			usedThere: new Set(),
			closed: new Set(),
			botWorkers: new Set(workers.map(row => row.path)),
			botRows: owners,
			botsRoot: BOTS_ROOT,
			projects: [],
			removed: [REMOVED],
			folder: () => ({ gone: false }),
			workspace: null,
			titleOf: row => sessionDisplayTitle(row, ""),
			hasContent: sessionHasContent,
			archived: new Set(),
			nested: new Set(),
			order: { pinnedSessions: [], pinnedGroups: [], groupOrder: [], sessionOrder: () => undefined },
			query: "",
			nameOf: key => key,
			...(options ? { pathOptions: options } : {}),
		};
		const rows = sidebarRows(facts);
		return rows.groups.map(group => ({
			project: group.cwd,
			sessions: group.sessions.map(row => row.path),
		}));
	}

	const paths = workers.map(row => row.path);

	it.each([
		["Case 1: the desktop with 유유's Home open", "desktop", true],
		["Case 2: the Mac mini without it", "mac-mini", false],
		["Case 3: the MacBook itself with it open", "macbook", true],
		["Case 3: the MacBook itself without it", "macbook", false],
		["the Mac mini with it open", "mac-mini", true],
		["the desktop without it", "desktop", false],
	] as const)("%s lists seuoffice with both running workers", (_, viewer, homeTab) => {
		for (const homeListed of [false, true])
			expect(draw179(viewer, { homeTab, homeListed })).toEqual([{ project: REMOVED, sessions: paths }]);
	});
});

it.runIf(process.env.MOMO_INTERACTION_PERF === "1")(
	"times separating activity for 20 bots among 2,500 sessions",
	() => {
		const bots = Array.from({ length: 20 }, (_, i) => ({
			...yuyu(),
			id: String(i),
			home: `/s/${i}`,
			folder: `${BOTS_ROOT}/bot-${i}`,
			sessions: [],
			workers: [],
		}));
		const rows = Array.from({ length: 2500 }, (_, i) =>
			info(`/s/${i}`, i < 200 ? bots[i % bots.length]!.folder : PROJECT),
		);
		const owners = botRowOwners(bots);
		const durations: number[] = [];
		for (let i = -5; i < 100; i++) {
			const start = performance.now();
			const projection = project("local-mac", { botRows: owners, sessions: rows, tabs: [] });
			const elapsed = performance.now() - start;
			expect(projection.botSessions.get(bots[0]!.folder)).toHaveLength(10);
			if (i >= 0) durations.push(elapsed);
		}
		reportLatency("sidebar bot activity", durations);
	},
);
