import { mkdir, mkdtemp, realpath, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it, type Mock, vi } from "vitest";
import type { IpcSpawnTabResult, SessionKind } from "../shared/ipc-types";
import type { SidecarLike } from "./sidecar-types";
import { newWindowSession, type SpawnTabDeps, spawnTabForWindow } from "./tab-spawn";
import type { ClientWindow } from "./web/client-window";

/** Minimal window (only the identity fields the guard touches). */
function fakeWindow(id = 1): ClientWindow {
	return {
		webContents: { id, send: () => {} },
		isDestroyed: () => false,
		once: () => {},
		removeListener: () => {},
	};
}

interface Harness {
	deps: SpawnTabDeps;
	acquire: Mock<(...args: unknown[]) => SidecarLike>;
	kindFor: Mock<(path: string) => Promise<SessionKind>>;
	recordedCwd: Mock<(path: string) => Promise<string | null>>;
	remoteKindFor: Mock<(device: string, path: string) => Promise<SessionKind>>;
	remoteDefaultWorkspace: Mock<(device: string) => Promise<string>>;
	sessionOwner: Mock<(path: string, device?: string) => { tabId: string; winId: number } | null>;
	fallbackCwd: Mock<(device: string | undefined) => string | null>;
	attachViewer: Mock<(win: ClientWindow, tabId: string) => boolean>;
}

/** acquire's placeholder/deferStart/title arguments for an explicit spawn; the device follows them. */
const SPAWNED = [false, false, undefined] as const;

function harness(): Harness {
	const acquire = vi.fn(() => ({}) as SidecarLike);
	const kindFor = vi.fn(async (_path: string): Promise<SessionKind> => "agent");
	const recordedCwd = vi.fn(async (_path: string): Promise<string | null> => null);
	const remoteKindFor = vi.fn(async (_device: string, _path: string): Promise<SessionKind> => "agent");
	const remoteDefaultWorkspace = vi.fn(async (_device: string) => "/host/work");
	const sessionOwner = vi.fn((_path: string, _device?: string): { tabId: string; winId: number } | null => null);
	const fallbackCwd = vi.fn((device: string | undefined): string | null => (device ? null : "/fallback"));
	const attachViewer = vi.fn((_win: ClientWindow, _tabId: string) => true);
	return {
		acquire,
		kindFor,
		recordedCwd,
		remoteKindFor,
		remoteDefaultWorkspace,
		sessionOwner,
		fallbackCwd,
		attachViewer,
		deps: {
			sidecarPool: { sessionOwner, acquire, attachViewer } as unknown as SpawnTabDeps["sidecarPool"],
			sessionIndex: { kindFor, recordedCwd },
			fallbackCwd,
			initialCwd: () => "/initial",
			defaultWorkspace: () => "/default-workspace",
			remote: { kindFor: remoteKindFor, defaultWorkspace: remoteDefaultWorkspace },
		},
	};
}

describe("spawnTabForWindow refusal contracts", () => {
	it("refuses an explicit chat payload against an agent file (I3: reject, never degrade)", async () => {
		const { deps, acquire, kindFor } = harness();
		const result = await spawnTabForWindow(deps, fakeWindow(), { sessionPath: "/s/agent.jsonl", kind: "chat" });

		expect(result).toEqual({ tabId: null, refusal: "kind-mismatch" });
		expect(acquire).not.toHaveBeenCalled();
		expect(kindFor).toHaveBeenCalledWith("/s/agent.jsonl");
	});

	it("refuses an explicit agent payload against a chat file", async () => {
		const { deps, acquire, kindFor } = harness();
		kindFor.mockResolvedValue("chat");
		const result = await spawnTabForWindow(deps, fakeWindow(), { sessionPath: "/s/chat.jsonl", kind: "agent" });

		expect(result).toEqual({ tabId: null, refusal: "kind-mismatch" });
		expect(acquire).not.toHaveBeenCalled();
	});

	it("spawns with the file's kind when the payload omits it (file is authoritative)", async () => {
		const { deps, acquire, kindFor } = harness();
		kindFor.mockResolvedValue("chat");
		const result = await spawnTabForWindow(deps, fakeWindow(), { sessionPath: "/s/chat.jsonl" });

		expect(result).toEqual({ tabId: expect.any(String), cwd: "/default-workspace" });
		expect(acquire).toHaveBeenCalledWith(
			"/default-workspace",
			expect.anything(),
			expect.any(String),
			"/s/chat.jsonl",
			"chat",
			undefined,
			false,
			...SPAWNED,
			undefined,
			undefined,
			undefined,
			undefined,
			undefined,
		);
	});

	it("acquires with the requested kind when it matches the file", async () => {
		const { deps, acquire, kindFor } = harness();
		kindFor.mockResolvedValue("chat");
		const result = await spawnTabForWindow(deps, fakeWindow(), { sessionPath: "/s/chat.jsonl", kind: "chat" });

		expect(result).toEqual({ tabId: expect.any(String), cwd: "/default-workspace" });
		expect(acquire).toHaveBeenCalledWith(
			"/default-workspace",
			expect.anything(),
			expect.any(String),
			"/s/chat.jsonl",
			"chat",
			undefined,
			false,
			...SPAWNED,
			undefined,
			undefined,
			undefined,
			undefined,
			undefined,
		);
	});

	it("owner wins over kind resolution (F-OWN checked first, kindFor not consulted)", async () => {
		const { deps, acquire, kindFor, sessionOwner } = harness();
		sessionOwner.mockReturnValue({ tabId: "t-owner", winId: 7 });
		const result: IpcSpawnTabResult | null = await spawnTabForWindow(deps, fakeWindow(), {
			sessionPath: "/s/owned.jsonl",
			kind: "chat",
		});

		expect(result).toEqual({ tabId: null, ownerTabId: "t-owner", ownerWinId: 7, refusal: "owned" });
		expect(kindFor).not.toHaveBeenCalled();
		expect(acquire).not.toHaveBeenCalled();
	});

	it("lets a web device's window view a session another window holds, and the other way round", async () => {
		const { deps, acquire, attachViewer, sessionOwner } = harness();
		sessionOwner.mockReturnValue({ tabId: "t-owner", winId: 7 });
		const phone = fakeWindow(-3);
		expect(await spawnTabForWindow(deps, phone, { sessionPath: "/s/a.jsonl" })).toEqual({
			tabId: "t-owner",
			attached: true,
		});
		expect(attachViewer).toHaveBeenCalledWith(phone, "t-owner");

		// A desktop window opening a session the phone owns views it too.
		sessionOwner.mockReturnValue({ tabId: "t-phone", winId: -3 });
		const desktop = fakeWindow(7);
		expect(await spawnTabForWindow(deps, desktop, { sessionPath: "/s/b.jsonl" })).toEqual({
			tabId: "t-phone",
			attached: true,
		});
		expect(attachViewer).toHaveBeenLastCalledWith(desktop, "t-phone");
		expect(acquire).not.toHaveBeenCalled();
	});

	it("keeps the refuse-or-focus rule between desktop windows and for the owner window itself", async () => {
		const { deps, attachViewer, sessionOwner } = harness();
		sessionOwner.mockReturnValue({ tabId: "t-owner", winId: 7 });
		expect(await spawnTabForWindow(deps, fakeWindow(8), { sessionPath: "/s/a.jsonl" })).toMatchObject({
			refusal: "owned",
		});
		sessionOwner.mockReturnValue({ tabId: "t-phone", winId: -3 });
		expect(await spawnTabForWindow(deps, fakeWindow(-3), { sessionPath: "/s/b.jsonl" })).toMatchObject({
			refusal: "owned",
		});
		expect(attachViewer).not.toHaveBeenCalled();
	});

	it("views a session a paired device's tab runs on this computer instead of spawning a second omp", async () => {
		const { deps, acquire, kindFor } = harness();
		const view = { kind: "agent", dispose: vi.fn() } as unknown as SidecarLike;
		const viewSession = vi.fn((path: string) => (path === "/s/hosted.jsonl" ? view : null));
		const acquireHostedView = vi.fn(() => true);
		const hostedDeps: SpawnTabDeps = {
			...deps,
			sidecarPool: { ...deps.sidecarPool, acquireHostedView } as unknown as SpawnTabDeps["sidecarPool"],
			hosted: { viewSession },
		};
		const win = fakeWindow(3);
		const result = await spawnTabForWindow(hostedDeps, win, { sessionPath: "/s/hosted.jsonl" });
		expect(result).toEqual({ tabId: expect.any(String), attached: true });
		expect(acquireHostedView).toHaveBeenCalledWith(win, result?.tabId, view, "/s/hosted.jsonl");
		expect(acquire).not.toHaveBeenCalled();
		expect(kindFor).not.toHaveBeenCalled();

		// Agent and chat never convert: a mismatched request leaves the device's tab alone.
		expect(await spawnTabForWindow(hostedDeps, win, { sessionPath: "/s/hosted.jsonl", kind: "chat" })).toEqual({
			tabId: null,
			refusal: "kind-mismatch",
		});
		expect(view.dispose).toHaveBeenCalledTimes(1);

		// A remote tab's session is never this computer's hosted one.
		await spawnTabForWindow(hostedDeps, win, { sessionPath: "/s/hosted.jsonl", device: "host-b" });
		expect(viewSession).toHaveBeenCalledTimes(2);
	});

	it("fresh tabs bypass auto-resume, spawn agent by default, and never consult kindFor", async () => {
		const { deps, acquire, kindFor } = harness();
		const result = await spawnTabForWindow(deps, fakeWindow(), { cwd: "/work" });

		expect(result?.tabId).toEqual(expect.any(String));
		expect(acquire).toHaveBeenCalledWith(
			"/work",
			expect.anything(),
			expect.any(String),
			undefined,
			"agent",
			undefined,
			true,
			...SPAWNED,
			undefined,
			undefined,
			undefined,
			undefined,
			undefined,
		);
		expect(kindFor).not.toHaveBeenCalled();
	});

	it("spawns Work as a full agent in the GUI default workspace", async () => {
		const { deps, acquire, kindFor } = harness();
		const result = await spawnTabForWindow(deps, fakeWindow(), { defaultWorkspace: true });

		expect(result).toEqual({ tabId: expect.any(String), cwd: "/default-workspace" });
		expect(acquire).toHaveBeenCalledWith(
			"/default-workspace",
			expect.anything(),
			expect.any(String),
			undefined,
			"agent",
			undefined,
			true,
			...SPAWNED,
			undefined,
			undefined,
			undefined,
			undefined,
			undefined,
		);
		expect(kindFor).not.toHaveBeenCalled();
	});

	it("runs a fresh chat tab in the default workspace, never the caller's project", async () => {
		const { deps, acquire } = harness();
		const result = await spawnTabForWindow(deps, fakeWindow(), { cwd: "/project", kind: "chat" });

		expect(result).toEqual({ tabId: expect.any(String), cwd: "/default-workspace" });
		expect(acquire).toHaveBeenCalledWith(
			"/default-workspace",
			expect.anything(),
			expect.any(String),
			undefined,
			"chat",
			undefined,
			true,
			...SPAWNED,
			undefined,
			undefined,
			undefined,
			undefined,
			undefined,
		);
	});

	it("reopens a chat an older Momo ran in ~/.omp/work there, and any other stored chat in ~/momo/chats", async () => {
		const home = await realpath(await mkdtemp(join(tmpdir(), "momo-chat-reopen-")));
		try {
			const chats = join(home, "momo", "chats");
			const legacy = join(home, ".omp", "work");
			await Promise.all([mkdir(chats, { recursive: true }), mkdir(legacy, { recursive: true })]);
			const { deps, kindFor, recordedCwd } = harness();
			deps.defaultWorkspace = () => chats;
			kindFor.mockResolvedValue("chat");
			recordedCwd.mockResolvedValue(legacy);
			expect(await spawnTabForWindow(deps, fakeWindow(), { sessionPath: "/s/old.jsonl" })).toEqual({
				tabId: expect.any(String),
				cwd: legacy,
			});
			recordedCwd.mockResolvedValue(join(home, "project"));
			expect(await spawnTabForWindow(deps, fakeWindow(), { sessionPath: "/s/moved.jsonl" })).toEqual({
				tabId: expect.any(String),
				cwd: chats,
			});
		} finally {
			await rm(home, { recursive: true, force: true });
		}
	});

	it("passes a worktree binding through to acquire (plan/20)", async () => {
		const { deps, acquire } = harness();
		const worktree = {
			name: "fix-login",
			branch: "omp/gui/fix-login",
			baseCwd: "/repo",
			path: "/wt/gui-fix-login-deadbeef",
		};
		const result = await spawnTabForWindow(deps, fakeWindow(), { cwd: "/wt/gui-fix-login-deadbeef", worktree });

		expect(result?.tabId).toEqual(expect.any(String));
		expect(acquire).toHaveBeenCalledWith(
			"/wt/gui-fix-login-deadbeef",
			expect.anything(),
			expect.any(String),
			undefined,
			"agent",
			worktree,
			true,
			...SPAWNED,
			undefined,
			undefined,
			undefined,
			undefined,
			undefined,
		);
	});

	it.each([
		{ backend: { kind: "provider_cli", provider: "codex" } as const, path: "momo-pending-abc" },
		{
			backend: { kind: "direct_api", provider: "open_ai" } as const,
			path: "direct:3f1c2a9e-8b7d-4c6e-9a51-0d2e4f6b8c13",
		},
	])("concurrent Home opens share one holder, then reopen the same $path after close", async ({ backend, path }) => {
		const { deps, acquire, sessionOwner } = harness();
		const cwd = await realpath(tmpdir());
		const payload = { cwd, sessionPath: path, backend, resumeHandle: { backend, nativeId: path, cwd } };
		let held: { tabId: string; winId: number } | null = null;
		sessionOwner.mockImplementation(session => (session === path ? held : null));
		acquire.mockImplementation((_cwd, win, tabId, session) => {
			expect(session).toBe(path);
			held = { tabId: String(tabId), winId: (win as ClientWindow).webContents.id };
			return {} as SidecarLike;
		});
		const open = (id: number) => spawnTabForWindow({ ...deps, anyWindowViews: true }, fakeWindow(id), payload);
		const [desktop, mobile] = await Promise.all([open(1), open(-1)]);
		expect(desktop?.tabId).toBeTruthy();
		expect(mobile?.tabId).toBe(desktop?.tabId);
		expect(acquire).toHaveBeenCalledTimes(1);
		const focused = await open(1);
		expect(focused?.tabId ?? focused?.ownerTabId).toBe(desktop?.tabId);
		held = null;
		expect((await open(1))?.tabId).toBeTruthy();
		expect(acquire).toHaveBeenCalledTimes(2);
	});

	it("passes an explicit backend through to acquire", async () => {
		const { deps, acquire } = harness();
		const backend = { kind: "provider_cli", provider: "codex" } as const;
		const result = await spawnTabForWindow(deps, fakeWindow(), { cwd: "/work", backend });

		expect(result?.tabId).toEqual(expect.any(String));
		expect(acquire).toHaveBeenCalledWith(
			"/work",
			expect.anything(),
			expect.any(String),
			undefined,
			"agent",
			undefined,
			true,
			...SPAWNED,
			undefined,
			undefined,
			undefined,
			backend,
			undefined,
		);
	});
});

describe("spawnTabForWindow reopening a stored session", () => {
	it("never opens an offline WSL copy as a fresh Windows tab in the caller’s folder", async () => {
		const { deps, acquire, recordedCwd } = harness();
		recordedCwd.mockResolvedValue(null);
		await expect(
			spawnTabForWindow(deps, fakeWindow(), { cwd: "/caller", sessionPath: `momo-wsl:${"a".repeat(32)}` }),
		).rejects.toThrow("[wsl_session_unavailable]");
		expect(recordedCwd).toHaveBeenCalledOnce();
		expect(acquire).not.toHaveBeenCalled();
	});

	it("reopens a WSL key in its registered folder even if the caller supplies a different workspace", async () => {
		const { deps, acquire, recordedCwd } = harness();
		const folder = await realpath(tmpdir());
		const key = `momo-wsl:${"a".repeat(32)}`;
		recordedCwd.mockResolvedValue(folder);
		await spawnTabForWindow(deps, fakeWindow(), { sessionPath: key, cwd: "/caller", defaultWorkspace: true });
		expect(acquire.mock.calls[0]?.slice(0, 7)).toEqual([
			folder,
			expect.anything(),
			expect.any(String),
			key,
			"agent",
			undefined,
			false,
		]);
	});

	it("opens it in the folder its file records, whatever folder the caller or the app is in", async () => {
		// Its real path, as stock records a session's cwd: os.tmpdir() can be an 8.3 short name on Windows runners.
		const home = await realpath(await mkdtemp(join(tmpdir(), "omp-spawn-home-")));
		try {
			const { deps, acquire, recordedCwd } = harness();
			recordedCwd.mockResolvedValue(home);
			const result = await spawnTabForWindow(deps, fakeWindow(), {
				cwd: "/Users/me/main-checkout",
				sessionPath: "/s/worktree-session.jsonl",
			});

			expect(result).toEqual({ tabId: expect.any(String) });
			expect(recordedCwd).toHaveBeenCalledWith("/s/worktree-session.jsonl");
			expect(acquire.mock.calls[0]?.[0]).toBe(home);
		} finally {
			await rm(home, { recursive: true, force: true });
		}
	});

	it("refuses, naming the folder, when the folder its file records is gone, and never opens it elsewhere", async () => {
		const gone = join(tmpdir(), `omp-spawn-gone-${process.pid}-${Date.now()}`);
		const { deps, acquire, recordedCwd } = harness();
		recordedCwd.mockResolvedValue(gone);
		const result = await spawnTabForWindow(deps, fakeWindow(), { sessionPath: "/s/removed-worktree.jsonl" });

		expect(result).toEqual({ tabId: null, refusal: "folder-missing", folder: gone });
		expect(acquire).not.toHaveBeenCalled();
	});

	it("keeps the caller's folder when the file records none", async () => {
		const { deps, acquire } = harness();
		await spawnTabForWindow(deps, fakeWindow(), { cwd: "/Users/me/project", sessionPath: "/s/old.jsonl" });

		expect(acquire.mock.calls[0]?.[0]).toBe("/Users/me/project");
	});

	it("opens nothing when reading the recorded folder fails, rather than taking another folder", async () => {
		const { deps, acquire, recordedCwd } = harness();
		recordedCwd.mockRejectedValue(new Error("stock helper timed out"));
		await expect(
			spawnTabForWindow(deps, fakeWindow(), { cwd: "/Users/me/main-checkout", sessionPath: "/s/x.jsonl" }),
		).rejects.toThrow("stock helper timed out");
		expect(acquire).not.toHaveBeenCalled();
	});

	it("offers the saved worktree disk care made of the missing folder, and restores it before opening when asked", async () => {
		const gone = join(await realpath(tmpdir()), `omp-spawn-saved-${process.pid}-${Date.now()}`);
		const { deps, acquire, recordedCwd } = harness();
		recordedCwd.mockResolvedValue(gone);
		const record = { id: "sv1", path: gone, branch: "omp/agent/x", removedAt: 1_800_000_000_000 };
		const restore = vi.fn(async (_id: string) => {
			await mkdir(gone, { recursive: true });
		});
		deps.savedWorktrees = { find: async folder => (folder === gone ? record : null), restore };
		try {
			const refused = await spawnTabForWindow(deps, fakeWindow(), { sessionPath: "/s/saved.jsonl" });
			expect(refused).toEqual({
				tabId: null,
				refusal: "folder-missing",
				folder: gone,
				saved: { id: "sv1", branch: "omp/agent/x", removedAt: 1_800_000_000_000 },
			});
			expect(restore).not.toHaveBeenCalled();
			expect(acquire).not.toHaveBeenCalled();

			const opened = await spawnTabForWindow(deps, fakeWindow(), {
				sessionPath: "/s/saved.jsonl",
				restoreSaved: true,
			});
			expect(restore).toHaveBeenCalledWith("sv1");
			expect(opened).toEqual({ tabId: expect.any(String) });
			expect(acquire.mock.calls[0]?.[0]).toBe(gone);
		} finally {
			await rm(gone, { recursive: true, force: true });
		}
	});
});

describe("spawnTabForWindow on a paired host", () => {
	it("never sends a WSL session reference to a peer as a Windows file", async () => {
		const { deps, acquire, remoteKindFor } = harness();
		await expect(
			spawnTabForWindow(deps, fakeWindow(), { device: "older-host", sessionPath: "MOMO-WSL:bad.jsonl" }),
		).rejects.toThrow("[wsl_session_unavailable]");
		expect(remoteKindFor).not.toHaveBeenCalled();
		expect(acquire).not.toHaveBeenCalled();
	});

	it("checks F-OWN and the file kind on the host, and runs a host chat in the host's default workspace", async () => {
		const { deps, acquire, kindFor, remoteKindFor, sessionOwner } = harness();
		remoteKindFor.mockResolvedValue("chat");
		const result = await spawnTabForWindow(deps, fakeWindow(), {
			device: "host-b",
			cwd: "/Users/b/project",
			sessionPath: "/Users/b/.omp/agent/sessions/x/s.jsonl",
		});

		expect(result).toEqual({ tabId: expect.any(String), cwd: "/host/work" });
		expect(sessionOwner).toHaveBeenCalledWith("/Users/b/.omp/agent/sessions/x/s.jsonl", "host-b");
		expect(remoteKindFor).toHaveBeenCalledWith("host-b", "/Users/b/.omp/agent/sessions/x/s.jsonl");
		expect(kindFor).not.toHaveBeenCalled();
		expect(acquire).toHaveBeenCalledWith(
			"/host/work",
			expect.anything(),
			expect.any(String),
			"/Users/b/.omp/agent/sessions/x/s.jsonl",
			"chat",
			undefined,
			false,
			...SPAWNED,
			"host-b",
			undefined,
			undefined,
			undefined,
			undefined,
		);
	});

	it("keeps the host's cwd as given for an agent session", async () => {
		const { deps, acquire } = harness();
		const result = await spawnTabForWindow(deps, fakeWindow(), {
			device: "host-b",
			cwd: "/Users/b/project",
			sessionPath: "/s/agent.jsonl",
		});

		expect(result).toEqual({ tabId: expect.any(String) });
		expect(acquire).toHaveBeenCalledWith(
			"/Users/b/project",
			expect.anything(),
			expect.any(String),
			"/s/agent.jsonl",
			"agent",
			undefined,
			false,
			...SPAWNED,
			"host-b",
			undefined,
			undefined,
			undefined,
			undefined,
		);
	});

	it("refuses a session another tab already holds on that host", async () => {
		const { deps, acquire, sessionOwner } = harness();
		sessionOwner.mockImplementation((_path, device) => (device === "host-b" ? { tabId: "t-b", winId: 2 } : null));
		const result = await spawnTabForWindow(deps, fakeWindow(), { device: "host-b", sessionPath: "/s/a.jsonl" });

		expect(result).toEqual({ tabId: null, ownerTabId: "t-b", ownerWinId: 2, refusal: "owned" });
		expect(acquire).not.toHaveBeenCalled();
	});

	it("opens in the host's Work workspace when no cwd on that host is known", async () => {
		const { deps, acquire, remoteDefaultWorkspace } = harness();
		const result = await spawnTabForWindow(deps, fakeWindow(), { device: "host-b" });

		expect(result).toEqual({ tabId: expect.any(String) });
		expect(remoteDefaultWorkspace).toHaveBeenCalledWith("host-b");
		expect(acquire).toHaveBeenCalledWith(
			"/host/work",
			expect.anything(),
			expect.any(String),
			undefined,
			"agent",
			undefined,
			true,
			...SPAWNED,
			"host-b",
			undefined,
			undefined,
			undefined,
			undefined,
		);
	});

	it("returns the host's Work workspace for a defaultWorkspace spawn", async () => {
		const { deps } = harness();
		const result = await spawnTabForWindow(deps, fakeWindow(), { device: "host-b", defaultWorkspace: true });

		expect(result).toEqual({ tabId: expect.any(String), cwd: "/host/work" });
	});

	it("opens a host row's conversation id on the host's tab.open, never asking the host for a file kind or folder", async () => {
		const { deps, acquire, kindFor, recordedCwd, remoteKindFor } = harness();
		const sessionFolder = vi.fn();
		deps.remote.sessionFolder = sessionFolder;
		// A v0.7.4 host refuses any reference but a stock file here.
		remoteKindFor.mockRejectedValue(
			new Error('Invalid sessions.kindFor parameters: Invalid string: must end with ".jsonl"'),
		);
		// What a host's row of a tab one of its windows runs names it by: Claude Code, Codex, Direct API, Antigravity.
		for (const [nativeId, kind] of [
			["6f1c2a9e-8b7d-4c6e-9a51-0d2e4f6b8c13", "chat"],
			["thread_abc", "agent"],
			["direct:3f1c2a9e-8b7d-4c6e-9a51-0d2e4f6b8c13", "agent"],
			["momo-pending-0a1b", "agent"],
		] as const) {
			acquire.mockClear();
			const result = await spawnTabForWindow(deps, fakeWindow(), {
				device: "host-b",
				cwd: "/Users/b/project",
				sessionPath: nativeId,
				kind,
			});
			expect(result).toEqual(
				kind === "chat" ? { tabId: expect.any(String), cwd: "/host/work" } : { tabId: expect.any(String) },
			);
			expect(acquire).toHaveBeenCalledWith(
				kind === "chat" ? "/host/work" : "/Users/b/project",
				expect.anything(),
				expect.any(String),
				nativeId,
				kind,
				undefined,
				false,
				...SPAWNED,
				"host-b",
				undefined,
				undefined,
				undefined,
				undefined,
			);
		}
		expect(remoteKindFor).not.toHaveBeenCalled();
		expect(sessionFolder).not.toHaveBeenCalled();
		expect(kindFor).not.toHaveBeenCalled();
		expect(recordedCwd).not.toHaveBeenCalled();

		// A stock file on that host is still looked up there, and a path never passes as a conversation id.
		for (const sessionPath of ["/Users/b/s.jsonl", "../x"]) {
			remoteKindFor.mockClear();
			await expect(spawnTabForWindow(deps, fakeWindow(), { device: "host-b", sessionPath })).rejects.toThrow(
				"must end with",
			);
			expect(remoteKindFor).toHaveBeenCalledWith("host-b", sessionPath);
		}
	});

	it("asks the host where a stored session belongs: a gone folder is refused with the host's saved worktree, Restore restores it there", async () => {
		const { deps, acquire } = harness();
		const sessionFolder = vi.fn(async (_device: string, _path: string, restore: boolean) =>
			restore
				? { folder: "C:/wt/gui-agent-x", missing: false, saved: null }
				: {
						folder: "C:/wt/gui-agent-x",
						missing: true,
						saved: { id: "sv9", branch: "omp/agent/x", removedAt: 1 },
					},
		);
		deps.remote.sessionFolder = sessionFolder;
		const refused = await spawnTabForWindow(deps, fakeWindow(), { device: "host-b", sessionPath: "C:/s/x.jsonl" });
		expect(refused).toEqual({
			tabId: null,
			refusal: "folder-missing",
			folder: "C:/wt/gui-agent-x",
			saved: { id: "sv9", branch: "omp/agent/x", removedAt: 1 },
		});
		expect(acquire).not.toHaveBeenCalled();

		await spawnTabForWindow(deps, fakeWindow(), {
			device: "host-b",
			sessionPath: "C:/s/x.jsonl",
			restoreSaved: true,
		});
		expect(sessionFolder).toHaveBeenLastCalledWith("host-b", "C:/s/x.jsonl", true);
		expect(acquire).toHaveBeenCalledTimes(1);

		// A host too old to answer: its own tab.open still refuses a gone folder, so the open goes on.
		sessionFolder.mockRejectedValueOnce(new Error("Unknown method: sessions.folder"));
		await spawnTabForWindow(deps, fakeWindow(), { device: "host-b", sessionPath: "C:/s/y.jsonl" });
		expect(acquire).toHaveBeenCalledTimes(2);

		// A restore still running on the host (its setup hook) holds the open; one that fails or times out opens nothing.
		const asked = Promise.withResolvers<void>();
		const held = Promise.withResolvers<{ folder: string; missing: boolean; saved: null }>();
		sessionFolder.mockImplementationOnce(() => {
			asked.resolve();
			return held.promise;
		});
		const holding = spawnTabForWindow(deps, fakeWindow(), {
			device: "host-b",
			sessionPath: "C:/s/x.jsonl",
			restoreSaved: true,
		});
		await asked.promise;
		expect(acquire).toHaveBeenCalledTimes(2);
		held.resolve({ folder: "C:/wt/gui-agent-x", missing: false, saved: null });
		await holding;
		expect(acquire).toHaveBeenCalledTimes(3);
		sessionFolder.mockRejectedValueOnce(new Error("Remote request timed out: sessions.folder"));
		await expect(
			spawnTabForWindow(deps, fakeWindow(), { device: "host-b", sessionPath: "C:/s/x.jsonl", restoreSaved: true }),
		).rejects.toThrow("timed out");
		expect(acquire).toHaveBeenCalledTimes(3);
	});
});

describe("newWindowSession (sessions.openNewWindow)", () => {
	const V074_REFUSAL = 'Invalid sessions.kindFor parameters: Invalid string: must end with ".jsonl"';

	it("opens a host's child on another backend in a new window without asking a v0.7.4 host for a file kind", async () => {
		const { deps, kindFor, recordedCwd, remoteKindFor } = harness();
		const sessionFolder = vi.fn();
		deps.remote.sessionFolder = sessionFolder;
		remoteKindFor.mockRejectedValue(new Error(V074_REFUSAL));
		// The sidebar's remote child row: its Claude Code session id, its folder on the host and its kind.
		const claudeId = "6f1c2a9e-8b7d-4c6e-9a51-0d2e4f6b8c13";
		expect(
			await newWindowSession(deps, {
				sessionPath: claudeId,
				device: "host-c",
				kind: "agent",
				cwd: "/Users/c/project",
				callerCwd: null,
			}),
		).toEqual({ cwd: "/Users/c/project", kind: "agent" });
		// A chat keeps its kind and runs in the host's Work workspace; an older caller sends none (an agent).
		expect(
			await newWindowSession(deps, { sessionPath: "thread_abc", device: "host-c", kind: "chat", callerCwd: null }),
		).toEqual({ cwd: "/host/work", kind: "chat" });
		expect(
			await newWindowSession(deps, { sessionPath: "momo-pending-0a1b", device: "host-c", callerCwd: "/Users/c/x" }),
		).toEqual({ cwd: "/Users/c/x", kind: "agent" });
		expect(remoteKindFor).not.toHaveBeenCalled();
		expect(sessionFolder).not.toHaveBeenCalled();
		expect(kindFor).not.toHaveBeenCalled();
		expect(recordedCwd).not.toHaveBeenCalled();
	});

	it("still reads a stored file's kind and folder on the computer that holds it", async () => {
		const { deps, kindFor, remoteKindFor } = harness();
		deps.remote.sessionFolder = async () => ({ folder: "/Users/c/wt", missing: false, saved: null });
		// The file's kind wins over the row's.
		expect(
			await newWindowSession(deps, {
				sessionPath: "/Users/c/s.jsonl",
				device: "host-c",
				kind: "chat",
				cwd: "/Users/c/project",
				callerCwd: null,
			}),
		).toEqual({ cwd: "/Users/c/wt", kind: "agent" });
		expect(remoteKindFor).toHaveBeenCalledWith("host-c", "/Users/c/s.jsonl");
		deps.remote.sessionFolder = async () => ({ folder: "/Users/c/gone", missing: true, saved: null });
		await expect(
			newWindowSession(deps, { sessionPath: "/Users/c/s.jsonl", device: "host-c", callerCwd: null }),
		).rejects.toThrow("[session_folder_missing]");
		// This computer's own: its index, and its caller's folder when the file records none.
		kindFor.mockResolvedValueOnce("agent");
		expect(await newWindowSession(deps, { sessionPath: "/s/a.jsonl", callerCwd: "/here" })).toEqual({
			cwd: "/here",
			kind: "agent",
		});
		expect(await newWindowSession(deps, { callerCwd: null })).toEqual({ cwd: "/initial", kind: undefined });
	});
});
