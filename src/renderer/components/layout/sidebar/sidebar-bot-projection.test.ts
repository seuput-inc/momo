/**
 * #163: one computer's sidebar projects and Bots section, drawn by its own window (local) and by a paired device's
 * section of it (remote, from a Mac and from a Windows computer), out of the same host data. The owner's report: a bot
 * on the MacBook ran a worker in `seuoffice`; the Mac mini listed it in that project, the MacBook and the Windows
 * computer drew it nowhere (it had left its project for a bot whose chats were folded). Every viewer now runs the one
 * projection (`sidebarBotProjection`), and a worker leaves its project only for a bot that draws it.
 */
import { describe, expect, it } from "vitest";
import { botRowOwners } from "../../../../shared/bot-row-owners";
import type { Bot } from "../../../../shared/bots";
import type { SessionInfo } from "../../../../shared/ipc-types";
import { sessionPathOptionsForPlatform } from "../../../../shared/session-path-match";
import { type RowGroup, type RowTab, type SidebarFacts, sidebarRows } from "../../../../shared/sidebar-rows";
import { sessionDisplayTitle, sessionHasContent } from "../../../lib/session-title";
import { reportLatency } from "../../../test-support/interaction-latency";
import { type BotChatsView, botChatsDrawn, botChatsPlace, sidebarBotProjection } from "../../bots/bot-projection";
import type { BotTreeFacts } from "../../bots/bot-view";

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

const projectFacts: BotTreeFacts = { archived: [], gone: [], botsRoot: BOTS_ROOT, sessionParents: {} };

type Viewer = "local-mac" | "remote-mac" | "remote-windows";

/** What each viewer gathers of the MacBook's sessions, as `Sidebar.tsx` and `SidebarDevices.tsx` do, then projects. */
function project(viewer: Viewer, view: BotChatsView, query = "") {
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
		query,
		nameOf: key => key,
		...(options ? { pathOptions: options } : {}),
	};
	const rows = sidebarRows(facts);
	const projection = sidebarBotProjection<RowGroup, SessionInfo>({
		groups: rows.groups,
		owners,
		bots: [bot],
		// This computer's own rows (with its live ones) locally; the host's list on a paired device.
		rows: remote ? sessions : rows.sessions,
		facts: projectFacts,
		...(options ? { options } : {}),
		query,
		view,
	});
	return {
		projects: projection.groups.map(group => ({
			project: group.cwd,
			sessions: group.sessions.map(row => row.path),
			folded: group.folded.map(row => row.path),
		})),
		bots: [...projection.trees].map(([id, tree]) => ({
			id,
			chats: tree.chats.map(row => row.path),
			workers: [...tree.children].map(([chat, rows]): [string, string[]] => [chat, rows.map(row => row.path)]),
		})),
	};
}

const VIEWERS: Viewer[] = ["local-mac", "remote-mac", "remote-windows"];
/**
 * Every place a viewer draws a session: its projects' rows, and the Bots section's workers only while that section
 * shows the bot's chats (`SidebarBots` folds them away otherwise).
 */
const drawn = (shape: ReturnType<typeof project>, view: BotChatsView, query: string) => [
	...shape.projects.flatMap(group => [...group.sessions, ...group.folded]),
	...(botChatsDrawn(yuyu(), view, query) ? shape.bots.flatMap(bot => bot.workers.flatMap(([, rows]) => rows)) : []),
];

const GROUPED: BotChatsView = {
	folded: false,
	groupsFolded: false,
	open: [],
	rooms: [
		{ id: "crew", members: ["yuyu"] },
		{ id: "ops", members: ["other", "yuyu"] },
	],
};

describe("one projection of a computer's sidebar for every viewer (#163)", () => {
	it("draws a grouped bot's chats in one place, also when two of its groups say they hold them", () => {
		const bot = { id: "yuyu" };
		const open = ["crew", "ops", "crew/yuyu", "ops/yuyu", "yuyu"];
		expect(botChatsPlace(bot, { ...GROUPED, open })).toBe("crew/yuyu");
		expect(botChatsPlace(bot, { ...GROUPED, open: ["ops", "crew/yuyu", "ops/yuyu"] })).toBe("ops/yuyu");
		expect(botChatsPlace(bot, { ...GROUPED, open: ["yuyu"] })).toBeUndefined();
		expect(botChatsPlace(bot, { ...GROUPED, rooms: [], open })).toBe("yuyu");
	});

	const views: Array<[string, BotChatsView, string]> = [
		["the bot folded", { folded: false, open: [] }, ""],
		["the bot unfolded", { folded: false, open: ["yuyu"] }, ""],
		["the Bots section folded", { folded: true, open: ["yuyu"] }, ""],
		["a filter finding the bot", { folded: false, open: [] }, "유유"],
		["a filter finding the worker only", { folded: false, open: ["yuyu"] }, "seuoffice"],
		// Its row is under its groups (#1013): only what is unfolded there draws its chats.
		["its group folded", { ...GROUPED, open: ["crew/yuyu"] }, ""],
		["its group unfolded and the bot folded in it", { ...GROUPED, open: ["crew"] }, ""],
		["the bot unfolded in its group", { ...GROUPED, open: ["crew", "crew/yuyu"] }, ""],
		["the bot unfolded in a folded group, the other group open", { ...GROUPED, open: ["ops", "crew/yuyu"] }, ""],
		["both its groups unfolded", { ...GROUPED, open: ["crew", "ops", "ops/yuyu"] }, ""],
		["the Bots section folded and its group open", { ...GROUPED, folded: true, open: ["crew", "crew/yuyu"] }, ""],
		["the Bot groups section folded", { ...GROUPED, groupsFolded: true, open: ["yuyu", "crew", "crew/yuyu"] }, ""],
		["what it had open under Bots before it joined", { ...GROUPED, open: ["yuyu"] }, ""],
		["a filter finding a grouped bot", { ...GROUPED, open: ["crew", "crew/yuyu"] }, "유유"],
	];

	it.each(views)(
		"draws the same projects and bots on the MacBook, a Mac and a Windows viewer with %s",
		(_, view, q) => {
			const [local, ...remote] = VIEWERS.map(viewer => project(viewer, view, q));
			for (const shape of remote) expect(shape).toEqual(local);
		},
	);

	it.each(views)("never draws the running worker nowhere, nor twice, with %s", (_, view, q) => {
		for (const viewer of VIEWERS)
			expect(drawn(project(viewer, view, q), view, q).filter(path => path === worker.path)).toHaveLength(1);
	});

	it("keeps the running worker in seuoffice under a folded bot, and under its chat once the bot unfolds", () => {
		for (const viewer of VIEWERS) {
			const folded = project(viewer, { folded: false, open: [] });
			expect(folded.projects).toEqual([{ project: PROJECT, sessions: [human.path, worker.path], folded: [] }]);
			expect(folded.bots).toEqual([{ id: "yuyu", chats: [home.path, opener.path], workers: [] }]);
			const open = project(viewer, { folded: false, open: ["yuyu"] });
			expect(open.projects).toEqual([{ project: PROJECT, sessions: [human.path], folded: [] }]);
			expect(open.bots).toEqual([
				{ id: "yuyu", chats: [home.path, opener.path], workers: [[opener.path, [worker.path]]] },
			]);
		}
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
	function draw179(
		viewer: Viewer179,
		{ homeTab, homeListed, view }: { homeTab: boolean; homeListed: boolean; view: BotChatsView },
	) {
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
		const projection = sidebarBotProjection<RowGroup, SessionInfo>({
			groups: rows.groups,
			owners,
			bots: [host],
			rows: remote ? sessions : rows.sessions,
			facts: projectFacts,
			...(options ? { options } : {}),
			query: "",
			view,
		});
		const projects = projection.groups.map(group => ({
			project: group.cwd,
			sessions: group.sessions.map(row => row.path),
		}));
		const underBot = botChatsDrawn(host, view, "")
			? [...(projection.trees.get("yuyu")?.children.values() ?? [])].flat().map(row => row.path)
			: [];
		return { projects, underBot };
	}

	const FOLDED: BotChatsView = { folded: false, open: [] };
	const OPEN: BotChatsView = { folded: false, open: ["yuyu"] };
	const paths = workers.map(row => row.path);

	it.each([
		["Case 1: the desktop with 유유's Home open", "desktop", true],
		["Case 2: the Mac mini without it", "mac-mini", false],
		["Case 3: the MacBook itself with it open", "macbook", true],
		["Case 3: the MacBook itself without it", "macbook", false],
		["the Mac mini with it open", "mac-mini", true],
		["the desktop without it", "desktop", false],
	] as const)("%s lists seuoffice with both running workers while 유유 is folded", (_, viewer, homeTab) => {
		for (const homeListed of [false, true])
			expect(draw179(viewer, { homeTab, homeListed, view: FOLDED })).toEqual({
				projects: [{ project: REMOVED, sessions: paths }],
				underBot: [],
			});
	});

	it("draws the same sidebar on every viewer, Home tab or not", () => {
		for (const homeListed of [false, true])
			for (const view of [FOLDED, OPEN]) {
				const reference = draw179("mac-mini", { homeTab: false, homeListed, view });
				for (const viewer of ["desktop", "mac-mini", "macbook"] as const)
					for (const homeTab of [false, true]) {
						// Without a listed Home, only the MacBook's own rows know a tab's Home: it may draw them under it.
						if (!homeListed && view === OPEN && viewer === "macbook" && homeTab) continue;
						expect(draw179(viewer, { homeTab, homeListed, view })).toEqual(reference);
					}
			}
	});

	it("Case 4: under the unfolded 유유 the workers list once, under its Home, and leave seuoffice", () => {
		for (const viewer of ["desktop", "mac-mini", "macbook"] as const)
			for (const homeTab of [false, true]) {
				const shape = draw179(viewer, { homeTab, homeListed: true, view: OPEN });
				expect(shape).toEqual({ projects: [], underBot: paths });
			}
	});

	it("never draws a running worker nowhere, nor twice", () => {
		for (const viewer of ["desktop", "mac-mini", "macbook"] as const)
			for (const homeTab of [false, true])
				for (const homeListed of [false, true])
					for (const view of [FOLDED, OPEN]) {
						const shape = draw179(viewer, { homeTab, homeListed, view });
						const drawnPaths = [...shape.projects.flatMap(group => group.sessions), ...shape.underBot];
						for (const path of paths) expect(drawnPaths.filter(entry => entry === path)).toHaveLength(1);
					}
	});
});

it("shares one host listing while preserving each bot's folder chats, registered refs and workers", () => {
	const other = { ...yuyu(), id: "other", folder: `${BOTS_ROOT}/other`, home: human.path, workers: [], sessions: [] };
	const bots = [yuyu(), other];
	const extra = info("/s/new", other.folder);
	const away = info("/s/away", other.folder, { device: "remote" });
	const projection = sidebarBotProjection({
		groups: [],
		owners: botRowOwners(bots),
		bots,
		rows: [home, opener, worker, human, extra, away],
		facts: projectFacts,
		query: "",
		view: { folded: false, open: ["yuyu", "other"] },
	});
	expect(projection.trees.get("yuyu")?.all).toEqual([home, opener]);
	expect(projection.trees.get("other")?.all).toEqual([human, extra]);
	expect(projection.trees.get("yuyu")?.children.get(opener.path)).toEqual([worker]);
});

it.runIf(process.env.MOMO_INTERACTION_PERF === "1")(
	"times changes to the expanded bot among 20 bots and 2,500 sessions",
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
			const projection = sidebarBotProjection({
				groups: [],
				owners,
				bots,
				rows,
				facts: projectFacts,
				query: "",
				view: { folded: false, open: [String((i + 5) % bots.length)] },
			});
			const elapsed = performance.now() - start;
			expect(projection.trees.get("0")?.chats).toHaveLength(10);
			if (i >= 0) durations.push(elapsed);
		}
		reportLatency("sidebar bot trees", durations);
	},
);
