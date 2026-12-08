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
import { type BotChatsView, type BotTreeFacts, botChatsDrawn, sidebarBotProjection } from "../../bots/bot-view";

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
	lookAround: null,
	tidy: null,
	quiet: [],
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
		runOf: () => null,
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

describe("one projection of a computer's sidebar for every viewer (#163)", () => {
	const views: Array<[string, BotChatsView, string]> = [
		["the bot folded", { folded: false, open: [] }, ""],
		["the bot unfolded", { folded: false, open: ["yuyu"] }, ""],
		["the Bots section folded", { folded: true, open: ["yuyu"] }, ""],
		["a filter finding the bot", { folded: false, open: [] }, "유유"],
		["a filter finding the worker only", { folded: false, open: ["yuyu"] }, "seuoffice"],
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
