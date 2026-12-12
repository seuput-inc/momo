import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { expect, it, onTestFinished, vi } from "vitest";
import { IPC_COMMANDS } from "../shared/ipc-types";
import { PROFILES_COMMAND, type ProfilesChange } from "../shared/profiles";
import { type SessionLink, sessionLink } from "../shared/session-links";
import { SIDEBAR_PROJECTS_COMMAND } from "../shared/sidebar-projects";
import { core } from "./core/process";
import { initDeletedSessions } from "./deleted-sessions";
import { ompPackageRoot } from "./omp-runtime";
import { HostSessionList } from "./remote/host-session-list";
import { SessionListShare } from "./session-list-share";
import { SessionSummaries } from "./session-summaries";
import { LocalSidebarProjects } from "./sidebar-projects";
import { SidecarPool } from "./sidecar-pool";
import { stockHelperRequest, stopStockHelper } from "./stock-helper";
import { INSTALLED_OMP } from "./test-bridge-probe";
import { IPC_POLICY } from "./web/ipc-policy";

const page = async <T>(channel: string, payload: object): Promise<T> =>
	(
		await core().call<{ value: T }>("ipc.call", {
			channel,
			dir: "invoke",
			caller: { key: "w12", window: 12 },
			args: [payload],
		})
	).result.value;

it("uses only shared index facts for a profile transfer, scoped search and link edits", async () => {
	const dir = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-session-page-")));
	const project = path.join(dir, "project");
	const elsewhere = path.join(dir, "elsewhere");
	await fs.mkdir(project);
	const file = path.join(dir, "a.jsonl");
	const other = path.join(dir, "b.jsonl");
	await Promise.all([file, other].map(name => fs.writeFile(name, "needle")));
	const process = core();
	const created = "2026-10-01T00:00:00Z";
	const row = {
		created,
		modified: created,
		status: "complete" as const,
		messageCount: 1,
		size: 6,
		title: null,
		firstMessage: "needle",
	};
	const rows = [
		{ ...row, id: "0", cwd: project, path: file },
		{ ...row, id: "1", cwd: elsewhere, path: other },
	];
	const owner = new SessionListShare(async () => rows);
	const share = new SessionListShare(async () => rows.slice(1));
	const changed = vi.fn();
	const profiles = vi.fn();
	const off = [process.on("sessions.linksChanged", changed), process.on("sessions.nativeChanged", profiles)];
	const index = "session-page";
	await process.call("ipc.start", { policy: IPC_POLICY, userData: dir });
	const sidebar = new LocalSidebarProjects({
		userData: dir,
		file: path.join(dir, "prefs.json"),
		read: () => undefined,
		defaultWorkspace: () => path.join(dir, "chats"),
		sessions: async () => [],
		onState: () => {},
		onProfiles: () => {},
		onPrefs: () => {},
		log: () => {},
	});
	onTestFinished(async () => {
		for (const unsubscribe of off) unsubscribe();
		sidebar.dispose();
		await process.stop();
		await fs.rm(dir, { recursive: true, force: true });
	});
	owner.expose("owner");
	share.expose(`index:${index}`);
	const initial = await owner.current();
	await share.current();
	await process.call("sessions.configure", {
		index,
		defaultCwd: project,
		processCwd: dir,
		sessionsRoot: dir,
	});
	await page(SIDEBAR_PROJECTS_COMMAND, { action: "add", path: project });
	const { id } = await page<ProfilesChange>(PROFILES_COMMAND, { action: "create", name: "Work" });
	expect(id).toBeTruthy();
	const { state } = await page<ProfilesChange>(PROFILES_COMMAND, {
		action: "transfer",
		path: project,
		from: "default",
		to: id,
	});
	expect(state.profiles.find(p => p.id === id)?.projects).toContain(project);
	expect(sidebar.state().foreign).toContain(project);
	expect(profiles).toHaveBeenCalledTimes(2);
	expect(await page(IPC_COMMANDS.SESSIONS_LIST, { scope: "local" })).toEqual([rows[0]]);
	expect(await page(IPC_COMMANDS.SESSIONS_LIST, { scope: "global", versioned: true })).toEqual(initial);
	const summaries = new SessionSummaries(() => []).current();
	expect(await page(IPC_COMMANDS.SESSION_SUMMARIES, {})).toEqual(summaries);
	await process.call("sessions.listed", { index, root: dir, rows });
	share.set(rows);
	expect(await page(IPC_COMMANDS.SESSIONS_SEARCH, { scope: "local", query: "needle", cwd: elsewhere })).toEqual([
		{ path: file },
	]);
	const url = "https://EXAMPLE.org:443/owner/name/pull/5/files";
	const edit = (type: string) =>
		page<SessionLink>(IPC_COMMANDS.SESSIONS_LINKS, { command: { type, url, sessionPath: file } });
	expect(await edit("session_link_add")).toEqual(sessionLink(url));
	expect(await edit("session_link_remove")).toEqual([]);
	expect(changed).toHaveBeenCalledTimes(2);
});

it("reads a paired catalog and its applied delta from the same native publication", async () => {
	const dir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-peer-page-"));
	await core().call("ipc.start", { policy: IPC_POLICY, userData: dir });
	onTestFinished(async () => {
		await core().stop();
		await fs.rm(dir, { recursive: true, force: true });
	});
	const device = "paired";
	const row = {
		path: "peer-session.jsonl",
		modified: "2026-10-01T00:00:00Z",
		ownerDeviceId: device,
		sessionRef: "live",
	};
	const read = vi.fn(async () => ({ version: "host.1", sessions: [row] }));
	const peer = new HostSessionList(device, { read, broadcast: vi.fn() });
	peer.expose(true);
	const listed = () => page(IPC_COMMANDS.SESSIONS_LIST, { scope: "global", device, versioned: true });
	const before = await peer.current();
	expect(await listed()).toEqual(before);
	peer.hostChanged({ base: "host.1", version: "host.2", set: [{ ...row, title: "Renamed" }], remove: [] });
	const after = await peer.current();
	expect(after.version).not.toEqual(before.version);
	expect(after.sessions[0]).toMatchObject({ device, title: "Renamed" });
	expect(await listed()).toEqual(after);
	expect(read).toHaveBeenCalledTimes(1);
	peer.expose(false);
});

it.skipIf(!ompPackageRoot(INSTALLED_OMP))(
	"lists, reads, moves, stops and deletes a stock session through the native owner",
	async () => {
		const dir = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-session-move-")));
		vi.stubEnv("PI_CODING_AGENT_DIR", dir);
		vi.stubEnv("PI_TEST_SESSION_OWNERS_DIR", path.join(dir, "owners"));
		const project = path.join(dir, "project");
		const target = path.join(dir, "target");
		const sessionsRoot = path.join(dir, "sessions");
		const index = "page-move";
		const changed = vi.fn();
		const off = core().on("sessions.changed", changed);
		onTestFinished(async () => {
			off();
			await stopStockHelper();
			await core().stop();
			vi.unstubAllEnvs();
			await fs.rm(dir, { recursive: true, force: true });
		});
		await Promise.all([project, target].map(folder => fs.mkdir(folder)));
		await core().call("ipc.start", { policy: IPC_POLICY, userData: dir });
		await core().call("sessions.configure", {
			index,
			sessionsRoot,
			defaultCwd: project,
			processCwd: dir,
		});
		const { sessionDir } = await stockHelperRequest<{ sessionDir: string }>("sessions.handoff_paths", {
			cwd: project,
		});
		await fs.mkdir(sessionDir, { recursive: true });
		const sessionPath = path.join(sessionDir, "2026-12-05T00-00-00-000Z_source.jsonl");
		const timestamp = new Date().toISOString();
		const message = { role: "user", content: "move me", timestamp: Date.now() };
		await fs.writeFile(
			sessionPath,
			`${[
				{ type: "session", version: 3, id: "source", cwd: project, timestamp },
				{ type: "message", id: "user1", parentId: null, timestamp, message },
			]
				.map(row => JSON.stringify(row))
				.join("\n")}\n`,
		);
		const indexCopy = new SessionListShare(async () => {
			throw new Error("Unexpected client scan");
		});
		indexCopy.expose(`index:${index}`);
		const listed = await page(IPC_COMMANDS.SESSIONS_LIST, { scope: "global", versioned: true });
		expect(listed).toMatchObject({
			sessions: [{ id: "source", path: sessionPath, cwd: project, firstMessage: "move me" }],
		});
		await vi.waitFor(() => expect(indexCopy.held()).toMatchObject({ sessions: [{ id: "source" }] }));
		const read = (file: string) => page(IPC_COMMANDS.SESSIONS_MESSAGES, { sessionPath: file });
		expect(await read(sessionPath)).toMatchObject([{ role: "user", content: "move me" }]);
		const outside = path.join(dir, "outside.jsonl");
		await fs.copyFile(sessionPath, outside);
		await expect(read(outside)).rejects.toThrow(/Invalid session path/);
		const moved = await page<string>(IPC_COMMANDS.SESSIONS_MOVE, { sessionPath, cwd: target });
		expect(moved).not.toBe(sessionPath);
		expect(changed.mock.calls[0]?.[0]).toEqual({ index, names: null });
		expect(await read(moved)).toMatchObject([{ role: "user", content: "move me" }]);
		await expect(fs.stat(sessionPath)).rejects.toMatchObject({ code: "ENOENT" });
		const deleted = initDeletedSessions(path.join(dir, "deleted-sessions.json"));
		const pool = new SidecarPool(() => {
			throw new Error("A delete cannot start a new tab");
		});
		pool.coreInstance();
		const seen = vi.fn();
		const unsubscribe = core().on("sessions.deleted", seen);
		try {
			await page(IPC_COMMANDS.SESSIONS_STOP, { sessionPath: moved });
			await page(IPC_COMMANDS.SESSIONS_DELETE, { sessionPath: moved });
			expect(deleted.has(moved)).toBe(true);
			expect(deleted.mutating(moved)).toBe(false);
			expect(seen.mock.calls[0]?.[0]).toMatchObject({ sessionPath: moved });
			await expect(fs.stat(moved)).rejects.toMatchObject({ code: "ENOENT" });
		} finally {
			unsubscribe();
			initDeletedSessions(null);
		}
	},
);
