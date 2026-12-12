import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { expect, it, onTestFinished, vi } from "vitest";
import { IPC_COMMANDS } from "../shared/ipc-types";
import { PROFILES_COMMAND, type ProfilesChange } from "../shared/profiles";
import { type SessionLink, sessionLink } from "../shared/session-links";
import { SIDEBAR_PROJECTS_COMMAND } from "../shared/sidebar-projects";
import { CorePort } from "./core/ports";
import { core } from "./core/process";
import { ompPackageRoot } from "./omp-runtime";
import { LocalSidebarProjects } from "./sidebar-projects";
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
	const folders = [{ cwd: elsewhere, sessionPath: other }];
	const rows = [
		{ cwd: project, path: file },
		{ cwd: elsewhere, path: other },
	];
	const port = new CorePort({
		listKnown() {
			return folders;
		},
		list() {
			return { version: "v1", sessions: rows };
		},
	});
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
		port.close();
		sidebar.dispose();
		await process.stop();
		await fs.rm(dir, { recursive: true, force: true });
	});
	await process.call("sessions.ipcPort", {
		port: port.id,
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
	expect(await page(IPC_COMMANDS.SESSIONS_LIST, { scope: "global", versioned: true })).toEqual({
		version: "v1",
		sessions: rows,
	});
	await process.call("sessions.listed", { index, root: dir, rows: rows.map((row, i) => ({ ...row, id: String(i) })) });
	folders.push({ cwd: project, sessionPath: file });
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

it.skipIf(!ompPackageRoot(INSTALLED_OMP))(
	"reads and moves a stock session without a main-side file callback",
	async () => {
		const dir = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-session-move-")));
		vi.stubEnv("PI_CODING_AGENT_DIR", dir);
		vi.stubEnv("PI_TEST_SESSION_OWNERS_DIR", path.join(dir, "owners"));
		const project = path.join(dir, "project");
		const target = path.join(dir, "target");
		const sessionsRoot = path.join(dir, "sessions");
		const index = "page-move";
		const port = new CorePort({});
		const changed = vi.fn();
		const off = core().on("sessions.changed", changed);
		onTestFinished(async () => {
			off();
			port.close();
			await stopStockHelper();
			await core().stop();
			vi.unstubAllEnvs();
			await fs.rm(dir, { recursive: true, force: true });
		});
		await Promise.all([project, target].map(folder => fs.mkdir(folder)));
		await core().call("ipc.start", { policy: IPC_POLICY, userData: dir });
		await core().call("sessions.ipcPort", {
			port: port.id,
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
	},
);
