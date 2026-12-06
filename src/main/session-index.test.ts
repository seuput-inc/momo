import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { once } from "node:events";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { createInterface } from "node:readline";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { SessionInfo } from "../shared/ipc-types";
import { core, stopCore } from "./core/process";
import { deletedSessions, initDeletedSessions } from "./deleted-sessions";
import { ompPackageRoot } from "./omp-runtime";
import { SessionIndex } from "./session-index";
import { SessionKindStore } from "./session-kinds";
import { StockSessionStore } from "./session-store";
import { INSTALLED_OMP } from "./test-bridge-probe";

const stockRoot = ompPackageRoot(INSTALLED_OMP);
const tempDirs: string[] = [];
const indexes: SessionIndex[] = [];
const previousAgent = process.env.PI_CODING_AGENT_DIR;

async function makeIndex(): Promise<{ index: SessionIndex; dir: string }> {
	const agent = await fs.mkdtemp(path.join(os.tmpdir(), "momo-session-index-"));
	tempDirs.push(agent);
	await fs.chmod(agent, 0o700);
	const realAgent = path.join(os.homedir(), ".omp", "agent");
	await fs.copyFile(path.join(realAgent, "config.yml"), path.join(agent, "config.yml")).catch(() => {});
	try {
		await fs.access(path.join(realAgent, "agent.db"));
		execFileSync("sqlite3", [
			path.join(realAgent, "agent.db"),
			`VACUUM INTO '${path.join(agent, "agent.db").replaceAll("'", "''")}'`,
		]);
	} catch {
		/* CI may have no stock database. */
	}
	process.env.PI_CODING_AGENT_DIR = agent;
	const dir = path.join(agent, "sessions");
	const index = new SessionIndex(dir, dir, path.join(agent, "session-kinds.json"));
	indexes.push(index);
	return { index, dir };
}

async function writeSession(dir: string, id: string, kind?: "chat", titleSlot = true): Promise<string> {
	const projectDir = path.join(dir, "project-x");
	await fs.mkdir(projectDir, { recursive: true });
	const file = path.join(projectDir, `${id}.jsonl`);
	const header = {
		type: "session",
		version: 3,
		id,
		timestamp: new Date().toISOString(),
		cwd: dir,
		...(kind ? { kind } : {}),
	};
	await fs.writeFile(
		file,
		`${titleSlot ? `${JSON.stringify({ type: "title", title: "" })}\n` : ""}${JSON.stringify(header)}\n`,
	);
	return file;
}

afterEach(async () => {
	for (const index of indexes.splice(0)) index.stop();
	if (previousAgent === undefined) delete process.env.PI_CODING_AGENT_DIR;
	else process.env.PI_CODING_AGENT_DIR = previousAgent;
	await Promise.all(tempDirs.splice(0).map(dir => fs.rm(dir, { recursive: true, force: true })));
});

it("keeps native history and an owned live lane when both stock and its WSL fallback are unavailable", async () => {
	const profile = await fs.mkdtemp(path.join(os.tmpdir(), "momo-wsl-catalog-"));
	tempDirs.push(profile);
	const index = new SessionIndex(
		path.join(profile, "stock"),
		profile,
		null,
		undefined,
		profile,
		{
			root: path.join(profile, "bots"),
			file: path.join(profile, "bots.json"),
		},
		profile,
	);
	indexes.push(index);
	const journals = path.join(profile, "agent-journals");
	const id = "0854b389-6c6a-461a-ba3c-0bd8dd7f58bc";
	await fs.mkdir(journals);
	const header = {
		type: "header",
		version: 1,
		journalId: id,
		backend: { kind: "direct_api", provider: "anthropic" },
		cwd: profile,
		createdAtMs: 1,
	};
	const entry = { type: "message", seq: 1, timestamp_ms: 1, message: { role: "user", content: "Synthetic fixture" } };
	await fs.writeFile(
		path.join(journals, id + ".jsonl"),
		[header, entry].map(record => JSON.stringify(record)).join("\n") + "\n",
	);
	vi.spyOn(index, "listKnown").mockResolvedValue(null);
	const rpc = vi.spyOn(core(), "call").mockRejectedValueOnce(new Error("WSL unavailable"));
	try {
		const lane = {
			ownerRef: "momo-live:fixture",
			tabId: "fixture",
			cwd: profile,
			kind: "agent",
			status: "running",
			stamp: 1,
		};
		const observed = vi.fn();
		index.onOwnerCatalog = observed;
		const copy = await index.ownerCatalog("owner", [lane]);
		expect(observed).toHaveBeenCalledWith(copy.sessions);
		expect(rpc).toHaveBeenCalledWith("sessions.wslRows", { profile });
		expect(copy.sources).toEqual({ stock: false, native: true, live: true });
		expect(copy.sessions.map(row => [row.ownerDeviceId, row.sessionRef]).sort()).toEqual([
			["owner", `momo-journal:anthropic:${id}`],
			["owner", lane.ownerRef],
		]);
	} finally {
		rpc.mockRestore();
	}
});

it("merges a pending Antigravity lane with its first journal and preserves its display title after restart", async () => {
	const profile = await fs.mkdtemp(path.join(os.tmpdir(), "momo-pending-catalog-"));
	tempDirs.push(profile);
	const make = () => {
		const index = new SessionIndex(
			path.join(profile, "stock"),
			profile,
			null,
			undefined,
			undefined,
			{ root: path.join(profile, "bots"), file: path.join(profile, "bots.json") },
			profile,
		);
		indexes.push(index);
		vi.spyOn(index, "listKnown").mockResolvedValue(null);
		return index;
	};
	const pending = "momo-pending-fixture";
	const id =
		"cli-antigravity-" +
		createHash("sha256")
			.update("antigravity:" + pending)
			.digest("hex")
			.slice(0, 32);
	const backend = { kind: "provider_cli", provider: "antigravity" };
	const lane = { ownerRef: "momo-live:fixture", backend, cwd: profile, kind: "agent", status: "running", stamp: 1 };
	const index = make();
	const read = (lanes: unknown[]) => index.ownerCatalog("owner", lanes);
	expect((await read([lane])).sessions).toMatchObject([{ sessionRef: lane.ownerRef }]);
	const dir = path.join(profile, "agent-journals");
	await fs.mkdir(dir);
	// A journal written by the previous version has no display metadata in its header.
	const header = { type: "header", version: 1, journalId: id, backend, cwd: profile, createdAtMs: 1 };
	const message = {
		type: "message",
		seq: 1,
		timestamp_ms: 1,
		message: { role: "user", content: "QA catalog visibility\nPrivate fixture detail" },
	};
	await fs.writeFile(
		path.join(dir, `${id}.jsonl`),
		`${[header, message].map(record => JSON.stringify(record)).join("\n")}\n`,
	);
	const saved = {
		path: `momo-journal:antigravity:${id}`,
		sessionRef: lane.ownerRef,
		title: "QA catalog visibility",
		firstMessage: "",
	};
	for (const live of [
		{ ...lane, journalId: id },
		{ ...lane, sessionPath: pending },
	]) {
		const { sessions } = await read([live]);
		expect(sessions).toMatchObject([{ ...saved, heldOnHost: true }]);
		expect(JSON.stringify(sessions)).not.toContain("Private fixture detail");
	}
	const hidden = new Set([pending]);
	expect(await index.listStored(new Set())).toMatchObject([{ path: saved.path, title: saved.title }]);
	expect(await index.searchStored("private DETAIL", [saved.path], new Set())).toEqual([
		{ path: saved.path, snippet: "Private fixture detail" },
	]);
	expect(await index.listStored(hidden)).toMatchObject([{ path: saved.path, title: null, agentHidden: true }]);
	expect(await index.searchStored("detail", [saved.path], hidden)).toEqual([]);
	const stock = { ...(await read([])).sessions[0]!, path: path.join(profile, "stock.jsonl"), id: "stock" };
	vi.spyOn(index, "listKnown").mockResolvedValueOnce([stock]);
	expect((await index.listStored(new Set()))?.map(row => row.path).sort()).toEqual([stock.path, saved.path].sort());
	await stopCore();
	const restored = make();
	expect((await restored.ownerCatalog("owner", [])).sessions).toMatchObject([{ ...saved, historyOnly: true }]);
	await restored.editNativeJournal(saved.path, { op: "rename", title: "New display title" });
	expect((await read([{ ...lane, journalId: id, title: saved.title }])).sessions).toMatchObject([
		{ ...saved, title: "New display title" },
	]);
});

it("refuses to move a session into a file or missing folder and leaves its journal intact", async () => {
	const root = await fs.mkdtemp(path.join(os.tmpdir(), "session-move-"));
	tempDirs.push(root);
	const file = await writeSession(root, "stay");
	const before = await fs.readFile(file);
	const index = new SessionIndex(root, root);
	indexes.push(index);
	for (const destination of [file, path.join(root, "missing")]) {
		await expect(index.moveSession(file, destination)).rejects.toThrow(
			`[not_a_directory] Not a directory: ${destination}`,
		);
	}
	expect(await fs.readFile(file)).toEqual(before);
});

it("omits deleted bot rows from a new index and search, keeping an ordinary sibling folder", async () => {
	const root = await fs.mkdtemp(path.join(os.tmpdir(), "momo-bot-index-"));
	tempDirs.push(root);
	const bots = { root: path.join(root, "managed"), file: path.join(root, "bots.json") };
	// A bots root manages its folders only once it is a real folder (core `paths::real_bots_root`).
	await fs.mkdir(bots.root);
	const folder = path.join(bots.root, "모모");
	const rows = await Promise.all(
		[folder, path.join(root, "renamed"), path.join(root, "managed-project")].map(
			async (cwd, i): Promise<SessionInfo> => {
				const file = await writeSession(root, String(i));
				return {
					path: file,
					id: String(i),
					cwd,
					created: "",
					modified: "",
					messageCount: 1,
					size: 0,
					title: null,
					status: "complete",
					firstMessage: "hello",
					...(i === 1 && { botChatId: "momo" }),
				};
			},
		),
	);
	const store = vi
		.spyOn(StockSessionStore.prototype, "list")
		.mockImplementation(async () => rows.map(row => ({ ...row })));
	const read = () => {
		const index = new SessionIndex(root, root, null, undefined, undefined, bots);
		indexes.push(index);
		return index;
	};
	try {
		await fs.writeFile(bots.file, JSON.stringify([{ id: "momo", name: "모모", folder }]));
		expect((await read().list("global")).filter(r => r.botChatId)).toHaveLength(1);
		await fs.writeFile(bots.file, "[]");
		const restored = read();
		expect((await restored.list("global")).map(r => r.cwd)).toEqual([rows[1]!.cwd, rows[2]!.cwd]);
		expect(await restored.searchContent("hello", [rows[0]!.path])).toEqual([]);
	} finally {
		store.mockRestore();
	}
});

it("searches only listed candidates, in caller order, and quotes original conversation text", async () => {
	const root = await fs.mkdtemp(path.join(os.tmpdir(), "session-search-"));
	tempDirs.push(root);
	const files = await Promise.all(["first", "second", "not-listed"].map(id => writeSession(root, id)));
	await Promise.all(
		files.map((file, i) => fs.appendFile(file, `${JSON.stringify({ message: { text: `Needle ${i} 𝄞` } })}\n`)),
	);
	const rows = files.slice(0, 2).map(
		(file, i): SessionInfo => ({
			path: file,
			id: String(i),
			cwd: root,
			created: "",
			modified: "",
			title: null,
			messageCount: 1,
			size: 0,
			status: "complete",
			firstMessage: "",
		}),
	);
	const stock = vi.spyOn(StockSessionStore.prototype, "list").mockResolvedValue(rows);
	try {
		const index = new SessionIndex(root, root);
		indexes.push(index);
		await index.list("global");
		const candidates = [...files].reverse();
		const expected = rows.map((row, i) => ({ path: row.path, snippet: `Needle ${i} 𝄞` })).reverse();
		expect(await index.searchContent("NEEDLE", candidates)).toEqual(expected);
		expect(await index.searchContent("\ud834", candidates)).toEqual(expected);
		stock.mockResolvedValue([]);
		await index.list("global");
		expect(await index.searchContent("needle", candidates)).toEqual([]);
	} finally {
		stock.mockRestore();
	}
});

it("lists the host key in its registered project and never opens that key with stock storage", async () => {
	const ref = `momo-wsl:${"a".repeat(32)}`;
	const cwd = path.resolve("registered-project");
	const row = {
		path: ref,
		id: ref,
		cwd,
		title: "Guest",
		openedBySession: "host-parent",
		status: "complete",
		created: "",
		modified: "",
		messageCount: 2,
		size: 48,
		firstMessage: "Hello",
	};
	const stock = vi.spyOn(StockSessionStore.prototype, "list").mockResolvedValue([]);
	const directory = vi.spyOn(StockSessionStore.prototype, "listDirectory").mockRejectedValue(new Error("not a file"));
	const deleted = vi.spyOn(deletedSessions(), "which").mockImplementation(paths => paths.map(() => false));
	const rpc = vi.spyOn(core(), "call");
	try {
		const index = new SessionIndex("stock", cwd, null, undefined, "host-profile");
		rpc.mockResolvedValueOnce({ result: { rows: [row] }, generation: 1, bin: null });
		expect(await index.list("local")).toEqual([row]);
		rpc.mockResolvedValueOnce({ result: { cwd, parent: "host-parent" }, generation: 1, bin: null });
		expect(await index.recordedCwd(ref)).toBe(cwd);
		rpc.mockRejectedValueOnce(new Error("unknown registration"));
		await expect(index.recordedCwd(ref)).rejects.toThrow("unknown registration");
		await expect(index.moveSession(ref, cwd)).rejects.toThrow("[wsl_session_unavailable]");
		expect(directory).not.toHaveBeenCalled();
	} finally {
		rpc.mockRestore();
		deleted.mockRestore();
		directory.mockRestore();
		stock.mockRestore();
	}
});

it("publishes a person-closed child until a real holder or newer conversation supersedes its close", async () => {
	const root = await fs.mkdtemp(path.join(os.tmpdir(), "session-person-close-"));
	tempDirs.push(root);
	const [child, remote, unrelated] = await Promise.all([
		writeSession(root, "child"),
		writeSession(root, "remote"),
		writeSession(root, "unrelated"),
	]);
	const closedAt = Date.now();
	const rows: SessionInfo[] = [child, remote, unrelated].map(file => ({
		path: file,
		id: file,
		cwd: root,
		created: "",
		modified: new Date(closedAt - 1).toISOString(),
		title: null,
		messageCount: 1,
		size: 100,
		status: "pending",
		firstMessage: '<momo-agent-message from="boss">',
		...(file === remote ? { promptOriginDevice: "studio" } : {}),
	}));
	const store = vi.spyOn(StockSessionStore.prototype, "list").mockImplementation(async () => [...rows]);
	try {
		const index = new SessionIndex(root, root);
		indexes.push(index);
		index.personClosedChildren = async () => [
			[child, "boss", closedAt],
			[remote, "boss", closedAt],
		];
		const initial = await index.listShared();
		expect(initial.sessions.filter(row => row.personClosedChild)).toEqual([
			{ ...rows[0], openedBySession: "boss", personClosedChild: true },
		]);
		const change = Promise.withResolvers<SessionInfo[]>();
		index.onListChange = delta => delta && change.resolve(delta.set);
		index.heldSessionsChanged(new Set([child, remote, unrelated]));
		expect(await change.promise).toEqual(expect.arrayContaining(rows.map(row => ({ ...row, restoredFamily: null }))));
		index.readRestoredFamilies = async () => [
			[child, "receipt-parent"],
			[remote, null],
			[unrelated, null],
		];
		await index.restoreFamilies(() => new Map([[unrelated, "closed-local-parent"]]));
		const inAnotherWindow = await index.list("global");
		expect(inAnotherWindow.find(row => row.path === child)?.restoredFamily).toBe("receipt-parent");
		expect(inAnotherWindow.find(row => row.path === unrelated)?.restoredFamily).toBe("closed-local-parent");
		expect(inAnotherWindow.find(row => row.path === remote)?.restoredFamily).toBeNull();
		rows[0]!.modified = new Date(closedAt + 1).toISOString();
		index.heldSessionsChanged(new Set());
		expect((await index.list("global")).find(row => row.path === child)).toEqual(rows[0]);
	} finally {
		store.mockRestore();
	}
});

describe.skipIf(!stockRoot)("SessionIndex using real stock storage", () => {
	it("keeps GUI kind overlays and handles headers with no title slot", async () => {
		const { index, dir } = await makeIndex();
		const chat = await writeSession(dir, "chat-one", "chat", false);
		await writeSession(dir, "agent-one");
		const infos = await index.list("global");
		expect(infos.find(info => info.id === "chat-one")?.kind).toBe("chat");
		expect(infos.find(info => info.id === "agent-one")?.kind).toBeUndefined();
		expect(await index.kindFor(chat)).toBe("chat");
		expect(await index.kindFor(path.join(dir, "missing.jsonl"))).toBe("agent");
	});

	it("labels a session its chat tab marked, in the list and in its kind, and saves the record", async () => {
		const { index, dir } = await makeIndex();
		const marked = await writeSession(dir, "marked-chat");
		await writeSession(dir, "agent-two");
		new SessionKindStore(path.join(path.dirname(dir), "session-kinds.json")).markChat("marked-chat");
		const infos = await index.list("global");
		expect(infos.find(info => info.id === "marked-chat")?.kind).toBe("chat");
		expect(infos.find(info => info.id === "agent-two")?.kind).toBeUndefined();
		expect(await index.kindFor(marked)).toBe("chat");
		expect(JSON.parse(await fs.readFile(path.join(path.dirname(dir), "session-kinds.json"), "utf8"))).toEqual({
			chat: ["marked-chat"],
		});
	});

	it("reads each listed session's header once for the legacy chat flag, again only for another session there", async () => {
		const { index, dir } = await makeIndex();
		const file = await writeSession(dir, "chat-one", "chat", false);
		expect((await index.list("global"))[0]?.kind).toBe("chat");
		// The same session's header is not read again: a list asked for after every append reads no file heads.
		const header = { type: "session", version: 3, id: "chat-one", timestamp: new Date().toISOString(), cwd: dir };
		await fs.writeFile(file, `${JSON.stringify(header)}\n`);
		expect((await index.list("global"))[0]?.kind).toBe("chat");
		// Another session at that path is.
		await fs.writeFile(file, `${JSON.stringify({ ...header, id: "agent-two" })}\n`);
		const infos = await index.list("global");
		expect(infos.map(info => [info.id, info.kind])).toEqual([["agent-two", undefined]]);
	});

	it("classifies errors, cancellation, truncation and unanswered tools like stock", async () => {
		const { index, dir } = await makeIndex();
		const cases = [
			{ id: "error", stopReason: "error", content: [], expected: "error" },
			{ id: "aborted", stopReason: "aborted", content: [], expected: "aborted" },
			{ id: "length", stopReason: "length", content: [], expected: "interrupted" },
			{
				id: "tool",
				stopReason: "toolUse",
				content: [{ type: "toolCall", id: "unanswered", name: "bash", arguments: {} }],
				expected: "interrupted",
			},
			{ id: "complete", stopReason: "stop", content: [{ type: "text", text: "done" }], expected: "complete" },
		];
		for (const item of cases) {
			const file = await writeSession(dir, item.id, undefined, false);
			await fs.appendFile(
				file,
				`${JSON.stringify({ type: "message", message: { role: "assistant", stopReason: item.stopReason, content: item.content } })}\n`,
			);
		}
		const infos = await index.list("global");
		for (const item of cases) expect(infos.find(info => info.id === item.id)?.status).toBe(item.expected);
		console.log(
			"Session status before -> stock:",
			cases.map(item => `${item.id}: complete -> ${item.expected}`).join(", "),
		);
	});

	it("refreshes changed files, filters local cwd and suppresses duplicate ids", async () => {
		const { index, dir } = await makeIndex();
		const file = await writeSession(dir, "growing");
		expect((await index.list("global"))[0]?.messageCount).toBe(0);
		await fs.appendFile(
			file,
			`${JSON.stringify({ type: "message", message: { role: "user", content: "next turn" } })}\n`,
		);
		const duplicateDir = path.join(dir, "legacy");
		await fs.mkdir(duplicateDir);
		await fs.copyFile(file, path.join(duplicateDir, "growing.jsonl"));
		const infos = await index.list("local", dir);
		expect(infos).toHaveLength(1);
		expect(infos[0]?.messageCount).toBe(1);
		expect(await index.list("local", os.tmpdir())).toEqual([]);
	});

	it("does not repair orphan backups and deletes session artifacts through stock", async () => {
		const { index, dir } = await makeIndex();
		const session = await writeSession(dir, "s1");
		await fs.mkdir(path.join(path.dirname(session), "s1", "nested"), { recursive: true });
		await fs.writeFile(path.join(path.dirname(session), "s1", "nested", "artifact.txt"), "artifact");
		await fs.copyFile(session, `${session}.123.bak`);
		await fs.copyFile(session, path.join(path.dirname(session), "orphan.jsonl.123.bak"));
		await index.list("global");
		await expect(fs.access(path.join(path.dirname(session), "orphan.jsonl"))).rejects.toThrow();
		await index.deleteSession(session);
		expect((await fs.readdir(path.dirname(session))).sort()).toEqual(["orphan.jsonl.123.bak"]);
		// A file already gone (a session never written, or a second delete) is deleted already.
		await index.deleteSession(session);
		await expect(index.deleteSession("/tmp/not-a-session")).rejects.toThrow("Invalid session path");
	});

	it("never lists a deleted session that a stray writer put back on disk", async () => {
		const { index, dir } = await makeIndex();
		const session = await writeSession(dir, "revenant");
		initDeletedSessions(null);
		deletedSessions().add(session);
		const listed = await index.list("global");
		initDeletedSessions(null);
		expect(listed.map(info => info.path)).not.toContain(session);
	});

	it("exits on stdin EOF even without an app quit handler", async () => {
		const { dir } = await makeIndex();
		const child = spawn("bun", [path.resolve("resources/gui-bridge/stock-helper/host.ts")], {
			stdio: ["pipe", "pipe", "pipe"],
			env: { ...process.env, OMP_PACKAGE_ROOT: stockRoot ?? "" },
		});
		const input = createInterface({ input: child.stdout });
		try {
			const reply = once(input, "line");
			child.stdin.write(`${JSON.stringify({ id: 1, method: "sessions.list", params: { sessionsRoot: dir } })}\n`);
			await reply;
			const exited = once(child, "exit");
			child.stdin.end();
			expect(await exited).toEqual([0, null]);
		} finally {
			input.close();
			child.kill();
		}
	});
});

describe("SessionIndex watcher", () => {
	/** Per awaited report: a real OS watcher, run beside a full gate (tsc, the build, the whole suite) on this Mac. */
	const REPORT_MS = 10_000;
	/** Recorded for a report without a path: anything may have changed. */
	const ANYTHING = "(anything)";

	async function sessionsRoot(): Promise<string> {
		const dir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-session-watch-"));
		tempDirs.push(dir);
		return dir;
	}

	/** A started index on `dir` that records every path it reports. */
	function watchSessions(dir: string) {
		const index = new SessionIndex(dir, dir);
		indexes.push(index);
		const reports: string[] = [];
		const wakers = new Set<() => void>();
		index.onChange = changed => {
			reports.push(changed ?? ANYTHING);
			for (const wake of wakers) wake();
		};
		index.start();
		// Resolves on the report itself; the timer is only the deadline. No fake clock: the OS watcher runs on real time.
		const within = (seen: () => boolean, ms: number) => {
			const { promise, resolve } = Promise.withResolvers<boolean>();
			const finish = (value: boolean) => {
				clearTimeout(timer);
				wakers.delete(check);
				resolve(value);
			};
			const check = () => {
				if (seen()) finish(true);
			};
			const timer = setTimeout(() => finish(false), ms);
			wakers.add(check);
			check();
			return promise;
		};
		/** `since`: only reports from that place in `reports` on count. */
		const reportedWithin = (file: string, ms: number, since = 0) => within(() => reports.includes(file, since), ms);
		return {
			reports,
			/**
			 * The OS starts delivering a moment after start() (FSEvents on macOS): a probe is rewritten until reported.
			 * Also proves, later in a test, that the watch still names what changes.
			 */
			async live(name = "probe.jsonl"): Promise<void> {
				const probe = path.join(dir, name);
				const since = reports.length;
				const deadline = performance.now() + REPORT_MS;
				do await fs.appendFile(probe, "{}\n");
				while (!(await reportedWithin(probe, 1000, since)) && performance.now() < deadline);
				expect(reports.slice(since)).toContain(probe);
			},
			/** Each file is reported within REPORT_MS (one deadline for all). */
			async reported(...files: string[]): Promise<void> {
				await Promise.all(files.map(file => reportedWithin(file, REPORT_MS)));
				expect(reports).toEqual(expect.arrayContaining(files));
			},
			/** Each file is reported after place `mark` of `reports`, within REPORT_MS (one deadline for all). */
			async since(mark: number, ...files: string[]): Promise<void> {
				await Promise.all(files.map(file => reportedWithin(file, REPORT_MS, mark)));
				expect(reports.slice(mark)).toEqual(expect.arrayContaining(files));
			},
			/** `seen` holds within `ms`; it is asked again at every report. */
			async seen(seen: () => boolean, ms: number): Promise<void> {
				expect(await within(seen, ms)).toBe(true);
			},
		};
	}

	it("reports new session files at both depths and none of the other files beside them", {
		timeout: 3 * REPORT_MS + 5000,
	}, async () => {
		const dir = await sessionsRoot();
		const artifacts = path.join(dir, "project-x", "session-one");
		await fs.mkdir(artifacts, { recursive: true });
		await fs.writeFile(path.join(artifacts, "tool-output.md"), "before\n");
		const watch = watchSessions(dir);
		await watch.live();
		// Each other file is written before a session file beside it, so a report for it would come first.
		await fs.writeFile(path.join(artifacts, "plan.md"), "a plan\n");
		await fs.writeFile(path.join(artifacts, "subagent.jsonl"), "{}\n");
		await watch.reported(path.join(artifacts, "subagent.jsonl"));
		await fs.writeFile(path.join(artifacts, "plan.md"), "a longer plan\n");
		await fs.appendFile(path.join(artifacts, "tool-output.md"), "after\n");
		await fs.writeFile(path.join(dir, "project-x", "session-two.jsonl"), "{}\n");
		await watch.reported(path.join(dir, "project-x", "session-two.jsonl"));
		expect(watch.reports.filter(file => file.endsWith(".md"))).toEqual([]);
	});

	// chokidar watched each directory on its own; on macOS every new one recreated libuv's single FSEvents stream, and
	// about one session file in a hundred written into a new directory under load went unreported until the next write.
	it("reports session files written the moment their project or session directory is made", {
		timeout: 2 * REPORT_MS + 5000,
	}, async () => {
		const dir = await sessionsRoot();
		await fs.mkdir(path.join(dir, "project-x"));
		const watch = watchSessions(dir);
		await watch.live();
		const files: string[] = [];
		for (let n = 0; n < 6; n++) {
			const project = path.join(dir, `project-${n}`);
			const artifacts = path.join(dir, "project-x", `session-${n}`);
			files.push(path.join(project, `session-${n}.jsonl`), path.join(artifacts, `subagent-${n}.jsonl`));
			await fs.mkdir(project);
			await fs.writeFile(path.join(project, `session-${n}.jsonl`), "{}\n");
			await fs.mkdir(artifacts);
			await fs.writeFile(path.join(artifacts, `subagent-${n}.jsonl`), "{}\n");
		}
		await watch.reported(...files);
	});

	it("reports a project directory renamed with its sessions in it", { timeout: 2 * REPORT_MS + 5000 }, async () => {
		const dir = await sessionsRoot();
		await fs.mkdir(path.join(dir, "project-old"));
		await fs.writeFile(path.join(dir, "project-old", "session.jsonl"), "{}\n");
		const watch = watchSessions(dir);
		await watch.live();
		// Stock's cwd-encoding migration moves a whole project directory: no session file event of its own.
		await fs.rename(path.join(dir, "project-old"), path.join(dir, "project-new"));
		await watch.reported(path.join(dir, "project-new"));
	});

	it("starts reporting once a missing sessions root is made", { timeout: 3 * REPORT_MS + 5000 }, async () => {
		const dir = path.join(await sessionsRoot(), "sessions");
		const watch = watchSessions(dir);
		// omp makes the root, a project and its first session together.
		await fs.mkdir(path.join(dir, "project-x"), { recursive: true });
		await fs.writeFile(path.join(dir, "project-x", "first.jsonl"), "{}\n");
		// start() may observe this as initial state; require reports only after the watch is live.
		await watch.live();
		await fs.writeFile(path.join(dir, "project-x", "second.jsonl"), "{}\n");
		await watch.reported(path.join(dir, "project-x", "second.jsonl"));
	});

	// What follows is what "no change is lost" rests on: each case is a way a watch could drop one.
	it("reports both names of a session file renamed in place", { timeout: 3 * REPORT_MS + 5000 }, async () => {
		const dir = await sessionsRoot();
		await fs.mkdir(path.join(dir, "project-x"));
		const watch = watchSessions(dir);
		await watch.live();
		const from = path.join(dir, "project-x", "old.jsonl");
		const to = path.join(dir, "project-x", "new.jsonl");
		await fs.writeFile(from, "{}\n");
		await watch.reported(from);
		const mark = watch.reports.length;
		await fs.rename(from, to);
		await watch.since(mark, from, to);
	});

	it("reports a deleted project directory and the sessions in it, then the next session", {
		timeout: 3 * REPORT_MS + 5000,
	}, async () => {
		const dir = await sessionsRoot();
		const project = path.join(dir, "project-x");
		const session = path.join(project, "one.jsonl");
		const subagent = path.join(project, "session-one", "sub.jsonl");
		await fs.mkdir(path.dirname(subagent), { recursive: true });
		await fs.writeFile(session, "{}\n");
		await fs.writeFile(subagent, "{}\n");
		const watch = watchSessions(dir);
		await watch.live();
		const mark = watch.reports.length;
		await fs.rm(project, { recursive: true });
		await watch.since(mark, project, session, subagent);
		await fs.mkdir(path.join(dir, "project-y"));
		await fs.writeFile(path.join(dir, "project-y", "two.jsonl"), "{}\n");
		await watch.reported(path.join(dir, "project-y", "two.jsonl"));
	});

	it("names every file of a burst of 1 000 writes, or says that anything may have changed", {
		timeout: 6 * REPORT_MS + 5000,
	}, async () => {
		const dir = await sessionsRoot();
		for (let n = 0; n < 10; n++) await fs.mkdir(path.join(dir, `project-${n}`));
		const watch = watchSessions(dir);
		await watch.live();
		const mark = watch.reports.length;
		const files = Array.from({ length: 1000 }, (_, n) => path.join(dir, `project-${n % 10}`, `session-${n}.jsonl`));
		await Promise.all(files.map(file => fs.writeFile(file, "{}\n")));
		await watch.seen(() => {
			const since = new Set(watch.reports.slice(mark));
			return since.has(ANYTHING) || files.every(file => since.has(file));
		}, 4 * REPORT_MS);
		// Whatever the OS dropped, the watch names what comes after.
		await watch.live("after.jsonl");
	});

	it("says anything may have changed when the sessions root is deleted, and again once it is remade", {
		timeout: 4 * REPORT_MS + 5000,
	}, async () => {
		const dir = path.join(await sessionsRoot(), "sessions");
		await fs.mkdir(path.join(dir, "project-x"), { recursive: true });
		await fs.writeFile(path.join(dir, "project-x", "one.jsonl"), "{}\n");
		const watch = watchSessions(dir);
		await watch.live();
		let mark = watch.reports.length;
		await fs.rm(dir, { recursive: true });
		await watch.since(mark, ANYTHING);
		// Written while nothing watches: no report names it, the one for the new watch covers it.
		mark = watch.reports.length;
		await fs.mkdir(path.join(dir, "project-x"), { recursive: true });
		await fs.writeFile(path.join(dir, "project-x", "between.jsonl"), "{}\n");
		await watch.since(mark, ANYTHING);
		await watch.live("after.jsonl");
	});

	it("watches again in the next core when the core that held the watch ended", {
		timeout: 4 * REPORT_MS + 5000,
	}, async () => {
		const dir = await sessionsRoot();
		const watch = watchSessions(dir);
		await watch.live();
		const held = core().pid;
		if (held === null) throw new Error("no core holds the watch");
		// Answers only when its core ends.
		const ended = core().call("core.echo", { waitFor: `session-index-${process.pid}` });
		const mark = watch.reports.length;
		process.kill(held);
		await expect(ended).rejects.toThrow(/exited/);
		// Written while no core runs: the next core's watch cannot name it.
		await fs.writeFile(path.join(dir, "between.jsonl"), "{}\n");
		await core().call("core.echo", {});
		await watch.since(mark, ANYTHING);
		await watch.live("after.jsonl");
	});
});
