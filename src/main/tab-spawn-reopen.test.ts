/**
 * Reopen Closed Tab of a CLI tab through the product's own session index (no stand-in for `recordedCwd`): the stock
 * worker's `sessions.list_directory` refuses a conversation id as "Invalid session path", so a CLI session must never
 * be looked up there, while an OMP file still is.
 */
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { IpcAgentBackendId, IpcSpawnTabPayload } from "../shared/ipc-types";
import { canonicalCwd } from "./canonical-cwd";
import { ompPackageRoot } from "./omp-runtime";
import { SessionIndex } from "./session-index";
import type { SidecarLike } from "./sidecar-types";
import { type SpawnTabDeps, spawnTabForWindow } from "./tab-spawn";
import { INSTALLED_OMP } from "./test-bridge-probe";
import type { ClientWindow } from "./web/client-window";

const previousAgent = process.env.PI_CODING_AGENT_DIR;
let agent: string;
let work: string;
let index: SessionIndex;
let acquire: ReturnType<typeof vi.fn<(...args: unknown[]) => SidecarLike>>;
let deps: SpawnTabDeps;

const win: ClientWindow = {
	webContents: { id: 1, send: () => {} },
	isDestroyed: () => false,
	once: () => {},
	removeListener: () => {},
};

beforeEach(async () => {
	agent = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-tab-reopen-")));
	process.env.PI_CODING_AGENT_DIR = agent;
	work = path.join(agent, "work");
	await fs.mkdir(work);
	const sessions = path.join(agent, "sessions");
	index = new SessionIndex(sessions, work, path.join(agent, "session-kinds.json"));
	acquire = vi.fn((..._args: unknown[]) => ({}) as SidecarLike);
	deps = {
		// The closed tab's session has no live owner; the window is empty.
		sidecarPool: {
			sessionOwner: () => null,
			acquire,
			attachViewer: () => false,
		} as unknown as SpawnTabDeps["sidecarPool"],
		sessionIndex: index,
		fallbackCwd: () => null,
		initialCwd: () => "/initial",
		defaultWorkspace: () => "/default-workspace",
		remote: {
			kindFor: async () => "agent",
			defaultWorkspace: async () => "/host/work",
		},
	};
});

afterEach(async () => {
	index.stop();
	if (previousAgent === undefined) delete process.env.PI_CODING_AGENT_DIR;
	else process.env.PI_CODING_AGENT_DIR = previousAgent;
	await fs.rm(agent, { recursive: true, force: true });
});

const ANTIGRAVITY: IpcAgentBackendId = { kind: "provider_cli", provider: "antigravity" };
const CLAUDE: IpcAgentBackendId = { kind: "provider_cli", provider: "claude_code" };
const CODEX: IpcAgentBackendId = { kind: "provider_cli", provider: "codex" };

/** What Reopen Closed Tab hands `tabs.spawn` for a closed CLI tab (`ClosedTab`, renderer tabs.ts). */
function reopen(backend: IpcAgentBackendId, nativeId: string, cwd = work): IpcSpawnTabPayload {
	return { cwd, sessionPath: nativeId, kind: "agent", backend, resumeHandle: { backend, nativeId, cwd } };
}

describe("Reopen Closed Tab of a CLI tab with the product's session index", () => {
	it.each([
		["an Antigravity tab whose first message agy never got", ANTIGRAVITY, "momo-pending-0a1b"],
		["an Antigravity conversation", ANTIGRAVITY, "conv-agy-7"],
		["a Claude session", CLAUDE, "claude-sess-3"],
		["a Codex thread", CODEX, "thread-99"],
		[
			"a Direct API conversation",
			{ kind: "direct_api", provider: "anthropic" } as IpcAgentBackendId,
			"direct:3f1c2a9e-8b7d-4c6e-9a51-0d2e4f6b8c13",
		],
	])("reopens %s on its backend and resume handle", async (_name, backend, nativeId) => {
		const payload = reopen(backend, nativeId);
		const result = await spawnTabForWindow(deps, win, payload);

		expect(result).toEqual({ tabId: expect.any(String) });
		expect(acquire).toHaveBeenCalledOnce();
		const args = acquire.mock.calls[0] ?? [];
		expect(args[0]).toBe(canonicalCwd(work));
		expect(args[3]).toBe(nativeId);
		expect(args[4]).toBe("agent");
		// Not a fresh tab: the backend resumes this conversation (an Antigravity journal included).
		expect(args[6]).toBe(false);
		expect(args[13]).toEqual(backend);
		expect(args[14]).toEqual(payload.resumeHandle);
	});

	it("reopens a paired host's CLI or direct API conversation there with its backend and handle", async () => {
		const DIRECT: IpcAgentBackendId = { kind: "direct_api", provider: "anthropic" };
		const kindFor = vi.fn(async () => "agent" as const);
		deps.remote = { ...deps.remote, kindFor };
		// Each backend's real id: a Codex thread, and a Direct API conversation's `direct:<UUID>`.
		for (const [backend, nativeId] of [
			[CODEX, "thread_7"],
			[DIRECT, "direct:3f1c2a9e-8b7d-4c6e-9a51-0d2e4f6b8c13"],
		] as const) {
			acquire.mockClear();
			// The host's folder: never checked or canonicalized on this computer (its `tab.open` checks both).
			const payload = {
				...reopen(backend, nativeId, "/host/project"),
				device: "host-b",
				resumeHandle: {
					backend,
					nativeId,
					cwd: "/host/project",
					metadata: { sessionTitle: "CSV 내보내기 필터", sessionTitleSource: "user" },
				},
			};
			expect(await spawnTabForWindow(deps, win, payload)).toEqual({ tabId: expect.any(String) });
			const args = acquire.mock.calls[0] ?? [];
			expect(args[0]).toBe("/host/project");
			expect(args[3]).toBe(nativeId);
			expect(args[10]).toBe("host-b");
			expect(args[13]).toEqual(backend);
			expect(args[14]).toEqual(payload.resumeHandle);
		}
		// No stock file on the host to ask a kind of.
		expect(kindFor).not.toHaveBeenCalled();
	});

	it("refuses a CLI tab whose recorded folder is gone instead of opening it elsewhere", async () => {
		const gone = path.join(agent, "removed-worktree");
		expect(await spawnTabForWindow(deps, win, reopen(CLAUDE, "claude-sess-3", gone))).toEqual({
			tabId: null,
			refusal: "folder-missing",
			folder: gone,
		});
		expect(acquire).not.toHaveBeenCalled();
	});

	it("refuses a conversation id whose handle does not name it, or an unknown backend, instead of opening OMP", async () => {
		const recordedCwd = vi.spyOn(index, "recordedCwd");
		const unknown = { kind: "provider_cli", provider: "cursor" } as unknown as IpcAgentBackendId;
		const noProvider = { kind: "direct_api" } as unknown as IpcAgentBackendId;
		for (const payload of [
			// The handle belongs to another backend.
			{ ...reopen(CLAUDE, "claude-sess-3"), resumeHandle: { backend: CODEX, nativeId: "claude-sess-3" } },
			// The handle names another conversation.
			{ ...reopen(CLAUDE, "claude-sess-3"), sessionPath: "claude-sess-4" },
			// The handle's backend is not one this build knows, though its kind matches.
			{ ...reopen(CLAUDE, "claude-sess-3"), resumeHandle: { backend: unknown, nativeId: "claude-sess-3" } },
			// The handle records a folder that is not clean and absolute.
			{ ...reopen(CODEX, "thread-99"), resumeHandle: { backend: CODEX, nativeId: "thread-99", cwd: "../x" } },
			// The backend asked for is not one this build knows, with a handle of the same unknown shape.
			reopen(unknown, "claude-sess-3"),
			reopen(noProvider, "direct:3f1c2a9e-8b7d-4c6e-9a51-0d2e4f6b8c13"),
			// A new tab on an unknown backend.
			{ cwd: work, kind: "agent", backend: unknown },
		] satisfies IpcSpawnTabPayload[]) {
			await expect(spawnTabForWindow(deps, win, payload)).rejects.toThrow("[invalid_agent_backend]");
		}
		expect(recordedCwd).not.toHaveBeenCalled();
		expect(acquire).not.toHaveBeenCalled();
	});

	it("looks anything that is not a CLI reopen up as a stock file, which refuses a non-file id", async () => {
		const outside = path.join(agent, "elsewhere", "x.jsonl");
		const recordedCwd = vi.spyOn(index, "recordedCwd");
		for (const payload of [
			// No backend, or OMP: a stock session, whatever the handle says.
			{ ...reopen(ANTIGRAVITY, "momo-pending-0a1b"), backend: undefined },
			{ ...reopen(ANTIGRAVITY, "momo-pending-0a1b"), backend: { kind: "omp" } as const },
			// A path is never a conversation id, even with a CLI backend and a handle naming it.
			reopen(CLAUDE, outside),
		] satisfies IpcSpawnTabPayload[]) {
			recordedCwd.mockClear();
			// The stock worker refuses it ("Invalid session path"), or there is no omp to ask (a runner without one).
			await expect(spawnTabForWindow(deps, win, payload)).rejects.toThrow(
				ompPackageRoot(INSTALLED_OMP) ? "Invalid session path" : /./,
			);
			expect(recordedCwd).toHaveBeenCalledWith(payload.sessionPath);
		}
		expect(acquire).not.toHaveBeenCalled();
	});

	it.skipIf(!ompPackageRoot(INSTALLED_OMP))(
		"still reads an OMP session file's folder through the session index",
		async () => {
			const file = path.join(agent, "sessions", "project-x", "omp-1.jsonl");
			await fs.mkdir(path.dirname(file), { recursive: true });
			const header = { type: "session", version: 3, id: "omp-1", timestamp: new Date().toISOString(), cwd: work };
			await fs.writeFile(file, `${JSON.stringify({ type: "title", title: "" })}\n${JSON.stringify(header)}\n`);
			const recordedCwd = vi.spyOn(index, "recordedCwd");
			const caller = path.join(agent, "caller");
			await fs.mkdir(caller);

			for (const backend of [undefined, { kind: "omp" } as const]) {
				acquire.mockClear();
				recordedCwd.mockClear();
				const result = await spawnTabForWindow(deps, win, {
					cwd: caller,
					sessionPath: file,
					kind: "agent",
					...(backend ? { backend } : {}),
					resumeHandle: { backend: ANTIGRAVITY, nativeId: file },
				});
				expect(result).toEqual({ tabId: expect.any(String) });
				expect(recordedCwd).toHaveBeenCalledWith(file);
				const args = acquire.mock.calls[0] ?? [];
				// The folder its file records, not the caller's.
				expect(args[0]).toBe(canonicalCwd(work));
				expect(args[3]).toBe(file);
				expect(args[14]).toBeUndefined();
			}
		},
	);
});
