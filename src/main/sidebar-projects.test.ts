import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import {
	SIDEBAR_PROJECTS_COMMAND,
	type SidebarProjectsRequest,
	type SidebarProjectsState,
} from "../shared/sidebar-projects";
import { canonicalCwd } from "./canonical-cwd";
import { core } from "./core/process";
import { gitSync, initRepo } from "./local/git/test-repos";
import { PrefsStore } from "./prefs-store";
import { SidebarProjectsStateSchema } from "./remote/app-protocol";
import { SessionListShare } from "./session-list-share";
import { SessionScratch } from "./session-scratch";
import {
	LocalSidebarProjects,
	linkedWorktreeRoot,
	projectOfFolder,
	SIDEBAR_PROJECTS_SYNC_DELAY_MS,
	SidebarProjects,
	type SidebarProjectsDeps,
	type SidebarProjectsSession,
} from "./sidebar-projects";
import { IPC_POLICY } from "./web/ipc-policy";

const WORKSPACE = "/home/me/.omp/work";

function session(cwd: string, created: string, extra: Partial<SidebarProjectsSession> = {}): SidebarProjectsSession {
	return {
		id: created,
		path: `${cwd}/${created}.jsonl`,
		cwd,
		created,
		messageCount: 2,
		title: "t",
		firstMessage: "hi",
		...extra,
	};
}

/** Folders as git sees them: a worktree names its main checkout, a gone folder nothing. */
const FOLDERS: Record<string, string | null> = {
	"/work/alpha": "/work/alpha",
	"/home/me/.omp/wt/gui-alpha-1234567": "/work/alpha",
	"/work/beta": "/work/beta",
	"/work/gamma": "/work/gamma",
	"/work/empty": "/work/empty",
	"/gone": null,
};

function harness(stored: unknown = undefined, extra: Partial<SidebarProjectsDeps> = {}) {
	let sessions: SidebarProjectsSession[] | null = [];
	let pinned: string[] = [];
	let saved: unknown = stored;
	const gone = new Set<string>();
	const pushes: SidebarProjectsState[] = [];
	const make = () =>
		new SidebarProjects({
			read: () => saved,
			write: state => {
				saved = JSON.parse(JSON.stringify(state));
			},
			sessions: async () => sessions,
			defaultWorkspace: () => WORKSPACE,
			canonical: canonicalCwd,
			// Git sees nothing in a folder that is gone (`projectOfFolder`).
			projectOf: async cwd => (gone.has(cwd) ? null : cwd in FOLDERS ? (FOLDERS[cwd] as string | null) : cwd),
			exists: async path => !gone.has(path),
			pinned: () => pinned,
			onState: state => pushes.push(state),
			now: () => 5_000,
			...extra,
		});
	return {
		projects: make(),
		reopen: make,
		setSessions: (next: SidebarProjectsSession[] | null) => {
			sessions = next;
		},
		setPinned: (next: string[]) => {
			pinned = next;
		},
		pushes,
		gone,
		saved: () => saved,
	};
}

const paths = (projects: SidebarProjects) => projects.state().projects.map(entry => entry.path);

describe("SidebarProjects", () => {
	it("reads registered projects without probing their folders or scanning sessions", async () => {
		let scans = 0;
		const h = harness(
			{ projects: [{ path: "/work/alpha" }] },
			{
				sessions: async () => {
					scans++;
					return [];
				},
				exists: async () => {
					scans++;
					return false;
				},
			},
		);
		const state = await h.projects.command({ action: "get", registeredOnly: true });
		expect(state.projects.map(project => project.path)).toEqual(["/work/alpha"]);
		expect(scans).toBe(0);
	});
	it("never registers a fresh bot chat as a project and removes old registrations on reload", async () => {
		const folder = "/custom/bots/모모";
		const h = harness({ projects: [{ path: folder, addedAt: 1 }] }, { botsRoot: "/custom/bots" });
		h.setSessions([session(folder, "now", { title: "새 세션", messageCount: 0 })]);
		await h.projects.add(folder);
		await h.projects.sync();
		expect(paths(h.projects)).toEqual([]);
		expect(paths(h.reopen())).toEqual([]);
	});
	it("keeps an older Momo's ~/.omp/bots and ~/.omp/work out of the projects beside ~/momo", async () => {
		const legacyBot = "/home/me/.omp/bots/old";
		const h = harness(
			{ projects: [{ path: legacyBot, addedAt: 1 }] },
			{ botsRoot: "/home/me/.momo/bots", defaultWorkspace: () => "/home/me/momo/chats" },
		);
		h.setSessions([
			session(legacyBot, "2026-10-01T00:00:00Z"),
			session("/home/me/.momo/bots/rex", "2026-10-01T00:00:00Z"),
			session("/home/me/.omp/work", "2026-10-02T00:00:00Z"),
			session("/home/me/momo/chats", "2026-10-02T00:00:00Z"),
			session("/work/beta", "2026-10-02T00:00:00Z"),
		]);
		await h.projects.add("/home/me/.omp/work");
		await h.projects.sync();
		expect(paths(h.projects)).toEqual(["/work/beta"]);
	});

	it("lists every folder that already has sessions on its first pass, a worktree's under its project", async () => {
		const h = harness();
		h.setSessions([
			session("/work/alpha", "2026-10-01T00:00:00Z"),
			session("/home/me/.omp/wt/gui-alpha-1234567", "2026-10-03T00:00:00Z"),
			session("/work/beta", "2026-10-02T00:00:00Z"),
			// Neither a chat, the Work workspace, a file with no conversation yet nor a folder that is gone is a project.
			session("/work/gamma", "2026-10-02T00:00:00Z", { kind: "chat" }),
			session(WORKSPACE, "2026-10-02T00:00:00Z"),
			session("/work/empty", "2026-10-02T00:00:00Z", { messageCount: 0, title: "", firstMessage: "" }),
			session("/gone", "2026-10-02T00:00:00Z"),
		]);
		await h.projects.sync();
		expect(h.projects.state().projects).toEqual([
			// The project sorts by its newest session, the worktree's included.
			{ path: "/work/alpha", addedAt: Date.parse("2026-10-03T00:00:00Z"), by: "sessions" },
			{ path: "/work/beta", addedAt: Date.parse("2026-10-02T00:00:00Z"), by: "sessions" },
		]);
		expect(h.pushes).toHaveLength(1);
		// The worktree's folder is named with its project, for a paired device that cannot ask this computer's git.
		expect(h.projects.state().worktrees).toEqual({ "/home/me/.omp/wt/gui-alpha-1234567": "/work/alpha" });
		// Kept across a relaunch.
		expect(paths(h.reopen())).toEqual(["/work/alpha", "/work/beta"]);
	});

	it("pushes native history and live worktree facts when the owner catalog arrives after an empty stock index", async () => {
		const project = "/work/alpha";
		const saved = "/home/me/momo/workspaces/alpha/agent-aaaa1111";
		const live = "/home/me/momo/workspaces/alpha/agent-bbbb2222";
		const pushed = Promise.withResolvers<SidebarProjectsState>();
		const { projects } = harness(
			{ projects: [{ path: project, addedAt: 1 }] },
			{
				projectOf: async () => project,
				worktreeKindOf: async () => "agent",
				onState: pushed.resolve,
			},
		);
		onTestFinished(() => projects.dispose());
		expect((await projects.command({ action: "get" })).worktrees).toEqual({});

		// Advance the scheduled sync only. The core answers asynchronously, so wait for the actual push.
		const modified = "2026-10-01T00:00:00Z";
		const row = (cwd: string) => ({
			...session(cwd, modified, { messageCount: 0, firstMessage: "" }),
			modified,
			size: 0,
			status: "complete" as const,
		});
		vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
		try {
			projects.observeOwnerSessions([
				{ ...row(saved), path: "momo-journal:codex:saved", catalogHistory: true },
				{ ...row(live), path: "momo-live:unsaved", ownerStatus: "running" },
			]);
			vi.advanceTimersByTime(SIDEBAR_PROJECTS_SYNC_DELAY_MS);
		} finally {
			vi.useRealTimers();
		}
		expect(SidebarProjectsStateSchema.parse(await pushed.promise)).toMatchObject({
			worktrees: { [saved]: project, [live]: project },
			worktreeKinds: { [saved]: "agent", [live]: "agent" },
		});
	});

	it("sends what each live worktree is beside its project, across the wire to a device and a relaunch", async () => {
		const WT = "/home/me/.omp/wt/gui-alpha-1234567";
		let saved: unknown;
		const make = () =>
			new SidebarProjects({
				read: () => saved,
				write: state => {
					saved = JSON.parse(JSON.stringify(state));
				},
				sessions: async () => [session("/work/alpha", "2026-10-01T00:00:00Z"), session(WT, "2026-10-03T00:00:00Z")],
				defaultWorkspace: () => WORKSPACE,
				projectOf: async cwd => (cwd === WT ? "/work/alpha" : cwd),
				worktreeKindOf: async cwd => (cwd === WT ? "agent" : null),
				exists: async () => true,
				onState: () => {},
				now: () => 5_000,
			});
		const host = make();
		await host.sync();
		expect(host.state().worktreeKinds).toEqual({ [WT]: "agent" });
		// The device's schema keeps it (an unknown key would be dropped on the link).
		expect(SidebarProjectsStateSchema.parse(JSON.parse(JSON.stringify(host.state()))).worktreeKinds).toEqual({
			[WT]: "agent",
		});
		expect(make().state().worktreeKinds).toEqual({ [WT]: "agent" });
	});

	it("sends which Autopilot run each live worktree belongs to, across the wire to a device and a relaunch", async () => {
		const RUN = "/home/me/.omp/wt/gui-2026-10-17-1111111";
		const CHILD = "/home/me/.omp/wt/gui-2026-10-17-c2-docs-2222222";
		let saved: unknown;
		const make = () =>
			new SidebarProjects({
				read: () => saved,
				write: state => {
					saved = JSON.parse(JSON.stringify(state));
				},
				sessions: async () => [
					session("/work/alpha", "2026-10-01T00:00:00Z"),
					session(RUN, "2026-10-02T00:00:00Z"),
					session(CHILD, "2026-10-03T00:00:00Z"),
				],
				defaultWorkspace: () => WORKSPACE,
				projectOf: async cwd => (cwd === RUN || cwd === CHILD ? "/work/alpha" : cwd),
				worktreeKindOf: async cwd => (cwd === RUN || cwd === CHILD ? "autopilot" : null),
				autopilotRunOf: async cwd =>
					cwd === RUN
						? { run: "2026-10-17", child: false }
						: cwd === CHILD
							? { run: "2026-10-17", child: true }
							: null,
				exists: async () => true,
				onState: () => {},
				now: () => 5_000,
			});
		const host = make();
		await host.sync();
		const runs = {
			[RUN]: { run: "2026-10-17", child: false },
			[CHILD]: { run: "2026-10-17", child: true },
		};
		expect(host.state().autopilotRuns).toEqual(runs);
		// The device's schema keeps it (an unknown key would be dropped on the link).
		expect(SidebarProjectsStateSchema.parse(JSON.parse(JSON.stringify(host.state()))).autopilotRuns).toEqual(runs);
		expect(make().state().autopilotRuns).toEqual(runs);
	});

	it("fills a run git cannot read yet from the branch of the tab bound to the worktree", async () => {
		const CHILD = "/home/me/.omp/wt/gui-2026-10-17-c2-docs-2222222";
		const host = new SidebarProjects({
			read: () => undefined,
			write: () => {},
			sessions: async () => [session("/work/alpha", "2026-10-01T00:00:00Z"), session(CHILD, "2026-10-03T00:00:00Z")],
			defaultWorkspace: () => WORKSPACE,
			projectOf: async cwd => (cwd === CHILD ? "/work/alpha" : cwd),
			worktreeKindOf: async () => null,
			autopilotRunOf: async () => null,
			worktreeBindings: () => [{ path: CHILD, branch: "autopilot/2026-10-17-c2-docs", baseCwd: "/work/alpha" }],
			exists: async () => true,
			onState: () => {},
			now: () => 5_000,
		});
		await host.sync();
		expect(host.state().autopilotRuns).toEqual({ [CHILD]: { run: "2026-10-17", child: true } });
	});

	it("moves a worktree folder an earlier pass listed as its own project under its project", async () => {
		// A pass whose git could not tell (not installed yet, slow at a Windows startup) listed agent worktrees as projects.
		const h = harness({
			projects: [
				{ path: "/work/beta", addedAt: 1 },
				{ path: "/home/me/.omp/wt/gui-alpha-1234567", addedAt: 3 },
			],
			removed: [],
			worktrees: {},
		});
		await h.projects.sync();
		expect(h.projects.state().projects).toEqual([
			{ path: "/work/beta", addedAt: 1 },
			{ path: "/work/alpha", addedAt: 3, by: "sessions" },
		]);
		expect(h.projects.state().worktrees).toEqual({ "/home/me/.omp/wt/gui-alpha-1234567": "/work/alpha" });
	});

	it("drops a listed Momo worktree folder that is gone, never a project of the person's that is", async () => {
		const h = harness({
			projects: [
				{ path: "/work/beta", addedAt: 1 },
				{ path: "/home/me/.omp/wt/gui-agent-m41hj7-5a1b2c3", addedAt: 2 },
				{ path: "/work/gui-tool-1234567x", addedAt: 3 },
			],
			removed: [],
			worktrees: {},
		});
		h.gone.add("/work/beta");
		h.gone.add("/home/me/.omp/wt/gui-agent-m41hj7-5a1b2c3");
		h.gone.add("/work/gui-tool-1234567x");
		await h.projects.sync();
		expect(h.projects.state().projects).toEqual([
			{ path: "/work/beta", addedAt: 1, missing: true },
			{ path: "/work/gui-tool-1234567x", addedAt: 3, missing: true },
		]);
	});

	// The owner's v0.7.4 report: a folder opened as `/tmp/…` listed a second group beside its sessions' `/private/tmp/…`.
	it.skipIf(process.platform === "win32")(
		"lists a folder opened through a symlink once, by its real path, as its tabs and sessions name it",
		async () => {
			const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "omp-sidebar-link-")));
			try {
				const real = path.join(root, "real", "proj");
				await fs.mkdir(real, { recursive: true });
				const link = path.join(root, "link");
				await fs.symlink(path.join(root, "real"), link, "dir");
				const h = harness();
				await h.projects.add(path.join(link, "proj"));
				await h.projects.add(real);
				await h.projects.command({ action: "add", path: `${link}/proj/` });
				expect(paths(h.projects)).toEqual([real]);
			} finally {
				await fs.rm(root, { recursive: true, force: true });
			}
		},
	);

	it.skipIf(process.platform === "win32")(
		"moves a symlinked path an older Momo stored to its real path, one entry, and asks the profiles by it",
		async () => {
			const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "omp-sidebar-stored-")));
			try {
				const real = path.join(root, "real", "proj");
				await fs.mkdir(real, { recursive: true });
				const link = path.join(root, "link");
				await fs.symlink(path.join(root, "real"), link, "dir");
				const stored = path.join(link, "proj");
				const gone = path.join(link, "gone");
				const asked: string[][] = [];
				const profileView = async (listed: string[]) => {
					asked.push(listed);
					return { foreign: [] };
				};
				// v0.7.4 listed the folder as reached (through the link), the person's own; a session there names its real path.
				const h = harness(
					{
						projects: [
							{ path: stored, addedAt: 1 },
							{ path: gone, addedAt: 2, missing: true },
						],
						removed: [],
					},
					{ profileView },
				);
				h.setSessions([session(real, "2026-01-01T00:00:00.000Z")]);
				h.gone.add(gone);
				await h.projects.sync();
				expect(h.projects.state().projects).toEqual([
					{ path: real, addedAt: 1 },
					{ path: gone, addedAt: 2, missing: true },
				]);
				expect(asked.at(-1)).toEqual([real, gone]);

				// The same stored list, then the person adds the folder by its real path: still one entry.
				const again = harness({ projects: [{ path: stored, addedAt: 1 }], removed: [] }, { profileView });
				await again.projects.add(real);
				await again.projects.add(stored);
				expect(again.projects.state().projects).toEqual([{ path: real, addedAt: 1 }]);
				expect(again.saved()).toMatchObject({ projects: [{ path: real, addedAt: 1 }] });
			} finally {
				await fs.rm(root, { recursive: true, force: true });
			}
		},
	);

	it("reads a linked worktree's main checkout from its .git file when git cannot answer", async () => {
		const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "omp-sidebar-wt-")));
		try {
			const main = path.join(root, "repo");
			const wt = path.join(root, "wt", "gui-agent-abc");
			await fs.mkdir(path.join(main, ".git", "worktrees", "gui-agent-abc"), { recursive: true });
			await fs.mkdir(wt, { recursive: true });
			await fs.writeFile(
				path.join(wt, ".git"),
				`gitdir: ${path.join(main, ".git", "worktrees", "gui-agent-abc")}\n`,
			);
			expect(await linkedWorktreeRoot(wt)).toBe(main);
			// A main checkout's .git is a folder; a plain folder has none: neither is a linked worktree.
			expect(await linkedWorktreeRoot(main)).toBeNull();
			expect(await linkedWorktreeRoot(root)).toBeNull();
			expect(await projectOfFolder(wt)).toBe(main);
			expect(await projectOfFolder(root)).toBe(root);
			expect(await projectOfFolder(path.join(wt, ".git"))).toBeNull();
			expect(await projectOfFolder(path.join(root, "missing"))).toBeNull();

			const alias = path.join(root, "alias");
			await fs.symlink(main, alias, "junction");
			for (const [text, expected] of [
				["header\r\ngitdir:\t../../alias/.git/worktrees/agent \r\n", main],
				["gitdir:\n../../gone/.git/worktrees/agent\n", path.join(root, "gone")],
				["gitdir: ../../repo/.git/modules/submodule\n", null],
				["gitdir: ../../repo/.GIT/worktrees/agent\n", null],
				["gitdir: ../../repo/.git/Worktrees/agent\n", null],
				["gitdir: ../../repo/.git/worktrees/agent/nested\n", null],
				["not a gitdir\n", null],
			] as const) {
				await fs.writeFile(path.join(wt, ".git"), text);
				expect(await linkedWorktreeRoot(wt), text).toBe(expected);
			}
			if (process.platform === "win32" && /^[a-z]:/i.test(root)) {
				const target = path.join(main, ".git", "worktrees", "agent");
				for (const hint of [target.slice(2), `${root.slice(0, 2)}..\\..\\repo\\.git\\worktrees\\agent`]) {
					await fs.writeFile(path.join(wt, ".git"), `gitdir: ${hint}`);
					expect(await linkedWorktreeRoot(wt), hint).toBe(main);
				}
			}
		} finally {
			await fs.rm(root, { recursive: true, force: true });
		}
	});

	it("uses git's main checkout for a worktree subfolder with no .git file of its own", async () => {
		const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "omp-sidebar-origin-")));
		try {
			const repo = path.join(root, "repo");
			const wt = path.join(root, "linked");
			await initRepo(repo);
			gitSync(repo, "worktree", "add", "-q", "--detach", wt);
			const sub = path.join(wt, "sub");
			await fs.mkdir(sub);
			expect(await linkedWorktreeRoot(sub)).toBeNull();
			expect(await projectOfFolder(sub)).toBe(repo);
			// A cached git answer still wins over a conflicting file hint.
			const other = path.join(root, "other");
			await fs.writeFile(path.join(sub, ".git"), `gitdir: ${path.join(other, ".git", "worktrees", "agent")}`);
			expect(await linkedWorktreeRoot(sub)).toBe(other);
			expect(await projectOfFolder(sub)).toBe(repo);
		} finally {
			await fs.rm(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
		}
	});

	it("names the session folders that are gone, for a paired device to hide their sessions", async () => {
		const h = harness();
		h.setSessions([session("/work/alpha", "2026-10-01T00:00:00Z"), session("/gone", "2026-10-02T00:00:00Z")]);
		await h.projects.sync();
		expect(h.projects.state().gone).toEqual(["/gone"]);
		h.setSessions([session("/work/alpha", "2026-10-01T00:00:00Z")]);
		await h.projects.sync();
		expect(h.projects.state().gone).toBeUndefined();
	});

	// The user's report (29 Oct 2026, "remote-only session bug again"): a paired device's section for this Mac showed
	// `gui-f-07-e-contracts-…` and `gui-f-05-work-time-…` groups this Mac's own sidebar hid. Their worktrees had been
	// removed, and this list kept the folders as if still there (the first answer was kept for good), or, after a
	// relaunch, named them gone with no project, so a session of one a tab held became a project of its own there.
	it("names a worktree removed while the app runs gone, still naming its project, across a read and a relaunch", async () => {
		const WT = "/home/me/.omp/wt/gui-alpha-1234567";
		const h = harness();
		h.setSessions([session("/work/alpha", "2026-10-01T00:00:00Z"), session(WT, "2026-10-03T00:00:00Z")]);
		await h.projects.sync();
		expect(h.projects.state().worktrees).toEqual({ [WT]: "/work/alpha" });
		expect(h.projects.state().gone).toBeUndefined();
		// Disk care removes the landed worktree; the session index does not change, a device's read comes in.
		h.gone.add(WT);
		const read = await h.projects.command({ action: "get" });
		expect(read.gone).toEqual([WT]);
		expect(read.worktrees).toEqual({ [WT]: "/work/alpha" });
		expect(h.pushes.at(-1)?.gone).toEqual([WT]);
		// A relaunch has no answer from the folder's life: the stored list still names its project.
		const reopened = h.reopen();
		await reopened.sync();
		expect(reopened.state().gone).toEqual([WT]);
		expect(reopened.state().worktrees).toEqual({ [WT]: "/work/alpha" });
		// The folder is never a project of its own.
		expect(paths(reopened)).toEqual(["/work/alpha"]);
	});

	it("reads a removed Momo worktree's project off its repository folder's mark when no pass saw the folder", async () => {
		const home = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "omp-sidebar-ws-")));
		onTestFinished(() => fs.rm(home, { recursive: true, force: true }));
		const workspaces = path.join(home, "momo", "workspaces");
		await fs.mkdir(path.join(workspaces, "beta"), { recursive: true });
		await fs.writeFile(path.join(workspaces, "beta", ".momo-repo"), "/work/beta\n");
		const F07 = path.join(workspaces, "beta", "f-07-e-contracts");
		// A folder of no marked repository, and an older Momo's folder: neither names a project.
		const STRAY = path.join(workspaces, "other", "topic");
		const LEGACY = "/home/me/.omp/wt/gui-alpha-1234567";
		const h = harness({
			projects: [
				{ path: "/work/alpha", addedAt: 1 },
				{ path: "/work/beta", addedAt: 2 },
			],
			removed: [],
			worktrees: {},
		});
		for (const folder of [F07, STRAY, LEGACY, "/gone"]) h.gone.add(folder);
		h.setSessions([F07, STRAY, LEGACY, "/gone"].map(folder => session(folder, "2026-10-03T00:00:00Z")));
		await h.projects.sync();
		expect([...(h.projects.state().gone ?? [])].sort()).toEqual([F07, STRAY, LEGACY, "/gone"].sort());
		expect(h.projects.state().worktrees).toEqual({ [F07]: "/work/beta" });
		expect(paths(h.projects)).toEqual(["/work/alpha", "/work/beta"]);
	});

	// The owner's report (13 Nov 2026): a computer's sidebar kept projects that only another device's agent sessions had
	// brought in (seuoffice, yuyu-mos on the Mac mini) after their sessions were deleted.
	it("drops a project only sessions brought in with its last session, unless pinned; keeps one the person opened", async () => {
		const h = harness();
		h.setSessions([
			session("/work/alpha", "2026-10-01T00:00:00Z"),
			session("/work/beta", "2026-10-02T00:00:00Z"),
			session("/work/gamma", "2026-10-03T00:00:00Z"),
		]);
		await h.projects.sync();
		// The person starts a session in gamma: it is theirs from now on.
		await h.projects.command({ action: "add", path: "/work/gamma" });
		h.setPinned(["/work/beta"]);
		h.setSessions([]);
		await h.projects.sync();
		expect(paths(h.projects)).toEqual(["/work/beta", "/work/gamma"]);
		expect(h.projects.state().removed).toEqual([]);
		// Kept across a relaunch, and the next session in alpha brings it back.
		expect(paths(h.reopen())).toEqual(["/work/beta", "/work/gamma"]);
		h.setSessions([session("/work/alpha", "2026-10-04T00:00:00Z")]);
		await h.projects.sync();
		expect(paths(h.projects)).toEqual(["/work/beta", "/work/gamma", "/work/alpha"]);
	});

	// The owner's rule: a project the person opened stays with no session. A list an older Momo stored records no
	// origin, so none of its projects can be told from the person's: they all stay, even with no session left.
	it("keeps every project an older Momo listed, with no session or not, and drops only one sessions brought in", async () => {
		const h = harness({
			projects: [
				{ path: "/work/alpha", addedAt: 1 },
				{ path: "/work/beta", addedAt: 2 },
			],
			removed: [],
			worktrees: {},
		});
		h.setSessions([session("/work/gamma", "2026-10-03T00:00:00Z")]);
		await h.projects.sync();
		expect(paths(h.projects)).toEqual(["/work/alpha", "/work/beta", "/work/gamma"]);
		h.setSessions([]);
		await h.projects.sync();
		expect(paths(h.reopen())).toEqual(["/work/alpha", "/work/beta"]);
	});

	it("drops nothing while the sessions cannot be read", async () => {
		const worktree = "/home/me/.omp/wt/gui-alpha-1234567";
		const h = harness({
			projects: [{ path: "/work/alpha", addedAt: 1, by: "sessions" }],
			removed: [],
			worktrees: { [worktree]: "/work/alpha" },
		});
		h.setSessions(null);
		await h.projects.sync();
		expect(paths(h.projects)).toEqual(["/work/alpha"]);
		expect(h.projects.state().worktrees).toEqual({ [worktree]: "/work/alpha" });
	});

	it("drops a removed project for good until the person opens the folder again", async () => {
		const h = harness();
		h.setSessions([session("/work/alpha", "2026-10-01T00:00:00Z")]);
		await h.projects.sync();
		await h.projects.command({ action: "remove", path: "/work/alpha" });
		expect(h.projects.state()).toMatchObject({ projects: [], removed: ["/work/alpha"] });
		// Its sessions are still there: they do not bring it back.
		await h.projects.sync();
		expect(paths(h.reopen())).toEqual([]);
		// Opening the folder (or one of its worktrees) does.
		await h.projects.command({ action: "add", path: "/home/me/.omp/wt/gui-alpha-1234567" });
		expect(h.projects.state()).toMatchObject({ projects: [{ path: "/work/alpha", addedAt: 5_000 }], removed: [] });
	});

	it("adds a folder the person opened, empty or not, but never the Work workspace", async () => {
		const h = harness();
		await h.projects.command({ action: "add", path: "/work/new" });
		await h.projects.command({ action: "add", path: "/work/new" });
		await h.projects.command({ action: "add", path: WORKSPACE });
		expect(h.projects.state().projects).toEqual([{ path: "/work/new", addedAt: 5_000 }]);
		expect(h.pushes).toHaveLength(1);
	});

	it("keeps a project whose folder went missing, marked, and unmarks it when it comes back", async () => {
		const h = harness({ projects: [{ path: "/work/alpha", addedAt: 1 }], removed: [] });
		h.gone.add("/work/alpha");
		await h.projects.command({ action: "get" });
		expect(h.projects.state().projects).toEqual([{ path: "/work/alpha", addedAt: 1, missing: true }]);
		h.gone.clear();
		await h.projects.sync();
		expect(h.projects.state().projects).toEqual([{ path: "/work/alpha", addedAt: 1 }]);
	});

	it("reads a damaged stored value as what it can", () => {
		const h = harness({
			projects: [{ path: "/a", addedAt: 1 }, { path: "" }, "x", { path: "/a" }],
			removed: [3, "/b"],
		});
		expect(h.projects.state()).toEqual({ projects: [{ path: "/a", addedAt: 1 }], removed: ["/b"], worktrees: {} });
	});

	it("never drops a project or forgets a removal, however long the lists grow", async () => {
		const many = Array.from({ length: 600 }, (_, index) => `/work/p${index}`);
		const h = harness({
			projects: many.map(path => ({ path, addedAt: 1 })),
			removed: many.map(path => `${path}-removed`),
		});
		expect(h.projects.state().projects).toHaveLength(600);
		await h.projects.command({ action: "add", path: "/work/p600" });
		await h.projects.command({ action: "remove", path: "/work/p0" });
		// The oldest empty project is still there and no earlier removal came back after a sync and a relaunch.
		h.setSessions(many.map(path => session(`${path}-removed`, "2026-10-01T00:00:00Z")));
		await h.projects.sync();
		const reopened = h.reopen().state();
		expect(reopened.projects.map(entry => entry.path)).toEqual([...many.slice(1), "/work/p600"]);
		expect(reopened.removed).toHaveLength(601);
		expect(reopened.removed).toContain("/work/p0");
	});

	it("files a session in a tab's scratch folder under the project of the session that owns the folder, never as a project", async () => {
		const dir = await fs.mkdtemp(path.join(os.tmpdir(), "sidebar-scratch-"));
		const root = path.join(dir, "scratch");
		const owned = path.join(root, "a".repeat(32));
		const orphan = path.join(root, "b".repeat(32));
		const file = path.join(dir, "session-scratch.json");
		await fs.writeFile(
			file,
			JSON.stringify({ scratch: [{ tag: "a".repeat(32), since: 1, sessions: ["/s/child.jsonl"] }] }),
		);
		const scratch = new SessionScratch(file, root, { log: () => {} });
		// An earlier pass listed the folder as a project of its own.
		const h = harness(
			{ projects: [{ path: owned, addedAt: 1, by: "sessions" }], removed: [] },
			{ scratchSessions: folder => scratch.sessionsOf(folder) },
		);
		h.setSessions([
			session("/home/me/.omp/wt/gui-alpha-1234567", "2026-10-01T00:00:00Z", { path: "/s/child.jsonl" }),
			// A test tab the child opened in its scratch folder, one in a folder inside it, one whose owner is unknown.
			session(owned, "2026-10-02T00:00:00Z"),
			session(path.join(owned, "clone"), "2026-10-02T00:00:00Z"),
			session(orphan, "2026-10-02T00:00:00Z"),
		]);
		await h.projects.sync();
		expect(paths(h.projects)).toEqual(["/work/alpha"]);
		expect(h.projects.state().worktrees).toMatchObject({
			[owned]: "/work/alpha",
			[path.join(owned, "clone")]: "/work/alpha",
		});
		expect(h.projects.state().worktrees[orphan]).toBeUndefined();
	});
});

describe("SidebarProjects with local profiles", () => {
	function profiled(foreign: { now: string[] | null }) {
		const asked: Array<{ paths: string[]; worktrees: Record<string, string> }> = [];
		const h = harness(
			{
				projects: [
					{ path: "/work/alpha", addedAt: 1 },
					{ path: "/work/beta", addedAt: 2 },
				],
				removed: [],
			},
			{
				profileView: async (paths, worktrees) => {
					asked.push({ paths, worktrees });
					return foreign.now === null ? null : { foreign: foreign.now };
				},
			},
		);
		return { ...h, asked };
	}

	it("names another profile's projects without storing that, and shows them again after a switch", async () => {
		const foreign = { now: ["/work/beta"] as string[] | null };
		const h = profiled(foreign);
		const state = await h.projects.command({ action: "get" });
		// The whole list stays (the core claims nothing it was not shown); the active profile's view leaves beta out.
		expect(state.projects.map(entry => entry.path)).toEqual(["/work/alpha", "/work/beta"]);
		expect(state.foreign).toEqual(["/work/beta"]);
		expect(h.asked.at(-1)?.paths).toEqual(["/work/alpha", "/work/beta"]);
		expect(JSON.stringify(h.saved())).not.toContain("foreign");
		// A paired device reads the same view of this computer's list.
		expect(SidebarProjectsStateSchema.parse(JSON.parse(JSON.stringify(state))).foreign).toEqual(["/work/beta"]);

		// Another window switched the profile: the view is read again and every window hears it, even unchanged.
		foreign.now = [];
		const before = h.pushes.length;
		await h.projects.profilesChanged();
		expect(h.projects.state().foreign).toBeUndefined();
		expect(h.pushes.length).toBe(before + 1);
		await h.projects.profilesChanged();
		expect(h.pushes.length).toBe(before + 2);
	});

	it("keeps the last view when the core cannot answer", async () => {
		const foreign = { now: ["/work/beta"] as string[] | null };
		const h = profiled(foreign);
		await h.projects.command({ action: "get" });
		foreign.now = null;
		await h.projects.command({ action: "get" });
		expect(h.projects.state().foreign).toEqual(["/work/beta"]);
	});

	it("refuses to list another profile's project here: the person moves it or switches", async () => {
		const h = profiled({ now: ["/work/beta"] });
		await h.projects.command({ action: "get" });
		await expect(h.projects.add("/work/beta")).rejects.toThrow("[profile_project_foreign]");
		// A folder of nobody's is listed and goes to the active profile.
		await h.projects.add("/work/gamma");
		expect(paths(h.projects)).toContain("/work/gamma");
		await expect.poll(() => h.asked.at(-1)?.paths).toContain("/work/gamma");
	});

	/** A core with profile files: who owns each folder (by key), the active profile, and every release asked of it. */
	function owned(owners: Record<string, string>, active = "default") {
		const releases: Array<{ paths: string[]; scope: "active" | "ended" }> = [];
		const extra: Partial<SidebarProjectsDeps> = {
			profileView: async paths => {
				for (const listed of paths) owners[listed] ??= active;
				return { foreign: paths.filter(listed => owners[listed] !== active) };
			},
			profileRelease: async (paths, scope) => {
				releases.push({ paths, scope });
				if (scope === "active" && paths.some(gone => owners[gone] !== undefined && owners[gone] !== active))
					throw new Error("[profile_project_foreign] another profile's");
				for (const gone of paths) delete owners[gone];
			},
		};
		return { extra, releases, owners };
	}

	it("releases a removed project's ownership, so its profile empties and another profile lists it again", async () => {
		const core = owned({ "/work/alpha": "default", "/work/beta": "default" });
		const h = harness(
			{
				projects: [
					{ path: "/work/alpha", addedAt: 1 },
					{ path: "/work/beta", addedAt: 2 },
				],
				removed: [],
			},
			core.extra,
		);
		await h.projects.command({ action: "get" });
		await h.projects.command({ action: "remove", path: "/work/beta" });
		expect(core.releases).toEqual([{ paths: ["/work/beta"], scope: "active" }]);
		expect(core.owners["/work/beta"]).toBeUndefined();
		expect(paths(h.projects)).toEqual(["/work/alpha"]);

		// Another profile is active now: the folder added there is its own, listed, never hidden as someone else's.
		const other = owned(core.owners, "p-work");
		const h2 = harness(h.saved(), other.extra);
		await h2.projects.command({ action: "get" });
		await h2.projects.command({ action: "add", path: "/work/beta" });
		expect(paths(h2.projects)).toContain("/work/beta");
		expect(h2.projects.state().foreign).not.toContain("/work/beta");
		expect(other.owners["/work/beta"]).toBe("p-work");
	});

	it("releases a project only sessions brought in once its last session ended", async () => {
		const core = owned({});
		const h = harness(undefined, core.extra);
		h.setSessions([session("/work/alpha", "2026-01-01T00:00:00Z"), session("/work/beta", "2026-01-02T00:00:00Z")]);
		await h.projects.sync();
		expect(core.owners).toEqual({ "/work/alpha": "default", "/work/beta": "default" });
		h.setSessions([session("/work/alpha", "2026-01-01T00:00:00Z")]);
		await h.projects.sync();
		expect(paths(h.projects)).toEqual(["/work/alpha"]);
		await expect.poll(() => core.releases).toEqual([{ paths: ["/work/beta"], scope: "ended" }]);
		expect(core.owners).toEqual({ "/work/alpha": "default" });
	});

	it("refuses to add a folder another profile still owns, even one no longer listed here", async () => {
		const core = owned({ "/work/gamma": "p-work" });
		const h = harness({ projects: [{ path: "/work/alpha", addedAt: 1 }], removed: ["/work/gamma"] }, core.extra);
		await h.projects.command({ action: "get" });
		await expect(h.projects.command({ action: "add", path: "/work/gamma" })).rejects.toThrow(
			"[profile_project_foreign]",
		);
		expect(paths(h.projects)).toEqual(["/work/alpha"]);
		expect(h.projects.state().removed).toEqual(["/work/gamma"]);
	});

	it("refuses to remove another profile's project: a stale window or a replayed removal wipes nothing", async () => {
		const core = owned({ "/work/alpha": "default", "/work/beta": "p-work" });
		const h = harness(
			{
				projects: [
					{ path: "/work/alpha", addedAt: 1 },
					{ path: "/work/beta", addedAt: 2 },
				],
				removed: [],
			},
			core.extra,
		);
		await h.projects.command({ action: "get" });
		const before = JSON.stringify(h.saved());
		await expect(h.projects.command({ action: "remove", path: "/work/beta" })).rejects.toThrow(
			"[profile_project_foreign]",
		);
		expect(paths(h.projects)).toEqual(["/work/alpha", "/work/beta"]);
		expect(h.projects.state().removed).toEqual([]);
		expect(JSON.stringify(h.saved())).toBe(before);
		expect(core.releases).toEqual([]);

		// The project moved after this list last read the view: the core refuses, and the list stays whole.
		core.owners["/work/alpha"] = "p-work";
		await expect(h.projects.command({ action: "remove", path: "/work/alpha" })).rejects.toThrow(
			"[profile_project_foreign]",
		);
		expect(paths(h.projects)).toEqual(["/work/alpha", "/work/beta"]);
		expect(JSON.stringify(h.saved())).toBe(before);
	});

	it("matches another profile's Windows project by any spelling of its folder", async () => {
		const h = harness(
			{ projects: [{ path: "C:\\work\\site", addedAt: 1 }], removed: [] },
			{ profileView: async () => ({ foreign: ["C:\\work\\site"] }) },
		);
		await h.projects.command({ action: "get" });
		await expect(h.projects.add("c:/WORK/site/")).rejects.toThrow("[profile_project_foreign]");
		await expect(h.projects.command({ action: "remove", path: "C:/work/site" })).rejects.toThrow(
			"[profile_project_foreign]",
		);
		expect(paths(h.projects)).toEqual(["C:\\work\\site"]);
	});
});

it("shares the native list between the page and host, reading only the index from main", async () => {
	const dir = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-projects-core-")));
	const project = path.join(dir, "project");
	await fs.mkdir(project);
	const prefs = new PrefsStore(path.join(dir, "prefs.json"));
	const states: SidebarProjectsState[] = [];
	const releases: string[] = [];
	let scans = 0;
	let prefsChanges = 0;
	let rows: SidebarProjectsSession[] | null = [session(project, "2026-10-01T00:00:00Z")];
	await core().call("ipc.start", { policy: IPC_POLICY, userData: dir });
	const client = new LocalSidebarProjects({
		userData: dir,
		file: prefs.path,
		read: () => prefs.get("sidebarProjects"),
		defaultWorkspace: () => path.join(dir, "chats"),
		sessions: async () => {
			scans++;
			return rows;
		},
		onState: state => states.push(state),
		onProfiles: state => releases.push(state.active),
		onPrefs: () => {
			prefsChanges++;
		},
		log: () => {},
	});
	const share = new SessionListShare(async () =>
		(rows ?? []).map(row => ({ ...row, modified: row.created, status: "complete" as const, size: 1 })),
	);
	const index = "sidebar-projects";
	share.expose(`index:${index}`);
	await share.current();
	onTestFinished(async () => {
		client.dispose();
		await core().stop();
		await fs.rm(dir, { recursive: true, force: true });
	});
	await core().call("sessions.configure", { index });
	const page = async (request: SidebarProjectsRequest) =>
		(
			await core().call<{ value: SidebarProjectsState }>("ipc.call", {
				channel: SIDEBAR_PROJECTS_COMMAND,
				dir: "invoke",
				caller: { key: "w12", window: 12, connId: null, deviceId: null },
				args: [request],
			})
		).result.value;
	expect((await page({ action: "get", registeredOnly: true })).projects).toEqual([]);
	expect(scans).toBe(0);
	const listed = await page({ action: "get" });
	expect(listed.projects).toEqual([{ path: project, by: "sessions", addedAt: Date.parse("2026-10-01T00:00:00Z") }]);
	expect(client.state()).toEqual(listed);
	expect(states.at(-1)).toEqual(listed);
	rows = null;
	share.stale();
	expect((await page({ action: "get" })).projects).toEqual(listed.projects);
	const pin = { action: "layout", change: { op: "set-group-pinned", cwd: project, pinned: true } } as const;
	await expect(page(pin)).rejects.toThrow("The host session list is unavailable");
	rows = [];
	await share.current();
	expect((await page(pin)).layout?.pinnedGroups).toEqual([project]);
	expect(prefsChanges).toBe(1);
	expect((await client.command({ action: "get" })).projects).toEqual(listed.projects);
	await client.command({ action: "remove", path: project });
	const after = await page({ action: "get", registeredOnly: true });
	expect(after.projects).toEqual([]);
	expect(after.removed).toEqual([project]);
	expect(releases).toEqual(["default"]);
	prefs.invalidate("sidebarProjects");
	expect(prefs.get("sidebarProjects")).toEqual({ projects: [], removed: [project], worktrees: {} });
});
