import { mkdtempSync, rmSync } from "node:fs";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import { tmpdir } from "node:os";
import * as path from "node:path";
import { join } from "node:path";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { codedError, ipcErrorCode } from "../shared/ipc-error-codes";
import { deletedSessions, initDeletedSessions } from "./deleted-sessions";
import {
	deleteSession,
	type HandOffDeps,
	handOffSession,
	onSessionDeleted,
	recordSessionDelete,
	type SessionTabs,
	sessionDeleteInProgress,
	setSessionDeleteLog,
} from "./session-mutations";

beforeEach(() => {
	initDeletedSessions(null);
});

function tabs(closes: boolean, running = false) {
	const calls: string[] = [];
	const fake: SessionTabs = {
		sessionOwner: () => ({ tabId: "tab-a", winId: 1 }),
		sessionOwnerIsLive: () => true,
		sessionRunning: () => running,
		commandForSession: vi.fn(async () => null),
		noteSessionName: () => {},
		closeSessionTab: vi.fn(async (sessionPath: string, device?: string) => {
			calls.push(`close ${sessionPath} ${device ?? "local"}`);
			return closes;
		}),
	};
	return { fake, calls };
}

describe("deleteSession", () => {
	it("refuses a WSL reference before closing its tab or touching a stock file", async () => {
		const { fake, calls } = tabs(true);
		const remove = vi.fn();
		await expect(deleteSession(fake, "momo-wsl:not-a-file.jsonl", undefined, remove)).rejects.toThrow(
			"[wsl_session_unavailable]",
		);
		expect(calls).toEqual([]);
		expect(remove).not.toHaveBeenCalled();
	});

	it("closes the tab holding the session (and waits for its omp), then deletes the stored file: no new session", async () => {
		const { fake, calls } = tabs(true);
		const deleteStored = vi.fn(async () => {
			calls.push("deleteStored");
		});
		await deleteSession(fake, "/s/a.jsonl", "host-b", deleteStored);
		expect(calls).toEqual(["close /s/a.jsonl host-b", "deleteStored"]);
		// Nothing asks any omp for a replacement session.
		expect(fake.commandForSession).not.toHaveBeenCalled();
		// Remembered as deleted on that device only, so no restore path anywhere brings it back.
		expect(deletedSessions().has("/s/a.jsonl", "host-b")).toBe(true);
		expect(deletedSessions().has("/s/a.jsonl")).toBe(false);
	});

	it("deletes Provider CLI native session ids locally and remotely without requiring a .jsonl suffix", async () => {
		const { fake, calls } = tabs(true);
		const deleteStored = vi.fn(async () => {
			calls.push("deleteStored");
		});
		const nativeId = "277bc529-d93a-421b-8f06-a35b3235d9c0";
		await deleteSession(fake, nativeId, undefined, deleteStored);
		expect(calls).toEqual([`close ${nativeId} local`, "deleteStored"]);
		expect(deletedSessions().has(nativeId)).toBe(true);

		const remote = tabs(true);
		await deleteSession(remote.fake, "momo-pending-0a1b", "host-b", async () => {
			remote.calls.push("deleteStored");
		});
		expect(remote.calls).toEqual(["close momo-pending-0a1b host-b", "deleteStored"]);
		expect(deletedSessions().has("momo-pending-0a1b", "host-b")).toBe(true);
	});

	it("scopes a native session's tombstone to its backend: (claude, id1) is blocked, (codex, id1) is not", async () => {
		const { fake } = tabs(true);
		const claude = { kind: "provider_cli", provider: "claude_code" } as const;
		const codex = { kind: "provider_cli", provider: "codex" } as const;
		const nativeId = "shared-native-id1";
		await deleteSession(fake, nativeId, undefined, async () => {}, undefined, claude);
		expect(deletedSessions().has(nativeId, undefined, claude)).toBe(true);
		expect(deletedSessions().has(nativeId, undefined, codex)).toBe(false);
		expect(deletedSessions().has(nativeId, undefined, { kind: "direct_api", provider: "anthropic" })).toBe(false);
		// The record keeps the backend that owned the id.
		expect(deletedSessions().list()).toEqual([expect.objectContaining({ path: nativeId, backend: claude })]);
		// On a paired device the same scope holds.
		await deleteSession(fake, nativeId, "host-b", async () => {}, undefined, codex);
		expect(deletedSessions().has(nativeId, "host-b", codex)).toBe(true);
		expect(deletedSessions().has(nativeId, "host-b", claude)).toBe(false);
		// The paired devices' notice carries the backend too, so their tombstones are scoped the same way.
		const closeSessionTabs = vi.fn(async () => () => {});
		await deleteSession(fake, "told-native-id", undefined, async () => {}, { closeSessionTabs }, codex);
		expect(closeSessionTabs).toHaveBeenCalledWith("told-native-id", codex);
		// Stock files stay unscoped, whoever asks.
		await deleteSession(fake, "/s/stock.jsonl", undefined, async () => {}, { closeSessionTabs }, { kind: "omp" });
		expect(closeSessionTabs).toHaveBeenLastCalledWith("/s/stock.jsonl", undefined);
		expect(deletedSessions().has("/s/stock.jsonl", undefined, codex)).toBe(true);
	});

	it("refuses while the holding tab runs a turn or compacts, and keeps the file", async () => {
		const { fake, calls } = tabs(false);
		const deleteStored = vi.fn(async () => {});
		const refused = await deleteSession(fake, "/s/a.jsonl", undefined, deleteStored).catch((error: unknown) => error);
		expect(ipcErrorCode(refused)).toBe("session_running");
		expect(calls).toEqual(["close /s/a.jsonl local"]);
		expect(deleteStored).not.toHaveBeenCalled();
		expect(deletedSessions().has("/s/a.jsonl")).toBe(false);
	});

	it("records nothing when the stored delete fails (the session is still there)", async () => {
		const { fake } = tabs(true);
		await expect(
			deleteSession(fake, "/s/b.jsonl", undefined, async () => {
				throw new Error("disk");
			}),
		).rejects.toThrow("disk");
		expect(deletedSessions().has("/s/b.jsonl")).toBe(false);
	});

	it("keeps its record across a relaunch", async () => {
		const dir = mkdtempSync(join(tmpdir(), "deleted-sessions-"));
		const file = join(dir, "deleted-sessions.json");
		initDeletedSessions(file);
		await deleteSession(tabs(true).fake, "/s/c.jsonl", undefined, async () => {});
		expect(initDeletedSessions(file).has("/s/c.jsonl")).toBe(true);
		rmSync(dir, { recursive: true, force: true });
	});

	it("this computer's own delete closes the devices' idle tabs first and tells them only once the file is gone", async () => {
		const { fake, calls } = tabs(true);
		const deviceTabs = {
			closeSessionTabs: vi.fn(async (sessionPath: string) => {
				calls.push(`devices ${sessionPath}`);
				return () => void calls.push(`told ${sessionPath}`);
			}),
		};
		await deleteSession(fake, "/s/d.jsonl", undefined, async () => void calls.push("deleteStored"), deviceTabs);
		expect(calls).toEqual(["devices /s/d.jsonl", "close /s/d.jsonl local", "deleteStored", "told /s/d.jsonl"]);

		// The stored delete fails: the file is still there, so no device may record it deleted.
		const failing = tabs(true);
		const failed = await deleteSession(
			failing.fake,
			"/s/f.jsonl",
			undefined,
			async () => {
				throw new Error("disk");
			},
			deviceTabs,
		).catch((error: unknown) => error);
		expect(failed).toBeInstanceOf(Error);
		expect(calls).not.toContain("told /s/f.jsonl");

		// A window's own tab runs: nothing is closed anywhere, no device is told the session went.
		const busy = tabs(true, true);
		deviceTabs.closeSessionTabs.mockClear();
		const refused = await deleteSession(busy.fake, "/s/e.jsonl", undefined, async () => {}, deviceTabs).catch(
			(error: unknown) => error,
		);
		expect(ipcErrorCode(refused)).toBe("session_running");
		expect(deviceTabs.closeSessionTabs).not.toHaveBeenCalled();
		expect(busy.calls).toEqual([]);
	});

	it("tells what else keeps the session that it is gone, only once its file is deleted", async () => {
		const told: string[] = [];
		const stop = onSessionDeleted((sessionPath, device) => void told.push(`${sessionPath} ${device ?? "local"}`));
		try {
			await deleteSession(tabs(true).fake, "/s/g.jsonl", "host-b", async () => {});
			await deleteSession(tabs(false).fake, "/s/h.jsonl", undefined, async () => {}).catch(() => undefined);
			await deleteSession(tabs(true).fake, "/s/i.jsonl", undefined, async () => {
				throw new Error("disk");
			}).catch(() => undefined);
			expect(told).toEqual(["/s/g.jsonl host-b"]);
		} finally {
			stop();
		}
	});

	it("fences concurrent opens from the first awaited close through storage and notices", async () => {
		const { fake } = tabs(true);
		const close = Promise.withResolvers<boolean>();
		const stored = Promise.withResolvers<void>();
		const storageEntered = Promise.withResolvers<void>();
		fake.closeSessionTab = vi.fn(() => close.promise);
		const notice = vi.fn(() => expect(sessionDeleteInProgress("/s/fenced.jsonl")).toBe(true));
		const stop = onSessionDeleted(notice);
		const deletion = deleteSession(fake, "/s/fenced.jsonl", undefined, async () => {
			storageEntered.resolve();
			await stored.promise;
		});
		try {
			expect(sessionDeleteInProgress("/s/fenced.jsonl")).toBe(true);
			expect(sessionDeleteInProgress("/s/fenced.jsonl", "other-device")).toBe(false);
			close.resolve(true);
			await storageEntered.promise;
			expect(sessionDeleteInProgress("/s/fenced.jsonl")).toBe(true);
			stored.resolve();
			await deletion;
			expect(notice).toHaveBeenCalledOnce();
			expect(sessionDeleteInProgress("/s/fenced.jsonl")).toBe(false);
			expect(deletedSessions().has("/s/fenced.jsonl")).toBe(true);
		} finally {
			close.resolve(true);
			stored.resolve();
			await deletion.catch(() => undefined);
			stop();
		}
	});

	it("matches live running owners across symlink alias paths so a live session cannot be deleted via an alias", async () => {
		const base = await fs.mkdtemp(path.join(os.tmpdir(), "momo-mut-alias-"));
		const realDir = path.join(base, "real");
		const aliasDir = path.join(base, "alias");
		await fs.mkdir(realDir, { recursive: true });
		await fs.symlink(realDir, aliasDir, "dir");
		const realFile = path.join(realDir, "live.jsonl");
		await fs.writeFile(realFile, "{}\n");
		const canonicalFile = await fs.realpath(realFile);
		const aliasFile = path.join(aliasDir, "live.jsonl");
		try {
			const runningPaths = new Set([canonicalFile]);
			const { fake } = tabs(true);
			const runningSpy = vi.fn((candidate: string) => runningPaths.has(candidate));
			fake.sessionRunning = runningSpy;
			fake.closeSessionTab = vi.fn(async candidate => !runningPaths.has(candidate));
			const deleteStored = vi.fn(async () => {});
			const deviceTabs = { closeSessionTabs: vi.fn(async () => () => {}) };

			const refused = await deleteSession(fake, aliasFile, undefined, deleteStored, deviceTabs).catch(
				(error: unknown) => error,
			);
			expect(ipcErrorCode(refused)).toBe("session_running");
			expect(runningSpy).toHaveBeenCalledTimes(1);
			expect(deleteStored).not.toHaveBeenCalled();
			expect(deviceTabs.closeSessionTabs).not.toHaveBeenCalled();

			// Also protects when no deviceTabs is passed (via closeSessionTab).
			runningSpy.mockClear();
			const refusedDirect = await deleteSession(fake, aliasFile, undefined, deleteStored).catch(
				(error: unknown) => error,
			);
			expect(ipcErrorCode(refusedDirect)).toBe("session_running");
			expect(runningSpy).toHaveBeenCalledTimes(1);
			expect(deleteStored).not.toHaveBeenCalled();

			// Idle alias delete invokes sessionRunning and closeSessionTab exactly once (no duplicate RPCs).
			const idleRunningSpy = vi.fn(() => false);
			const closedIdle: string[] = [];
			const idleStub: SessionTabs = {
				sessionOwner: candidate => (candidate === canonicalFile ? { tabId: "tab-canon", winId: 1 } : null),
				sessionOwnerIsLive: () => true,
				sessionRunning: idleRunningSpy,
				commandForSession: vi.fn(async () => null),
				noteSessionName: () => {},
				closeSessionTab: vi.fn(async candidate => {
					closedIdle.push(candidate);
					return true;
				}),
			};
			await deleteSession(idleStub, aliasFile, undefined, async () => {});
			expect(idleRunningSpy).toHaveBeenCalledTimes(1);
			expect(closedIdle).toEqual([canonicalFile]);

			// When no tab owns either path (e.g. Windows 8.3 short path vs canonical), sessionRunning and
			// closeSessionTab are each called once.
			const unownedRunningSpy = vi.fn(() => false);
			const closedUnowned: string[] = [];
			const unownedStub: SessionTabs = {
				...idleStub,
				sessionOwner: () => null,
				sessionRunning: unownedRunningSpy,
				closeSessionTab: vi.fn(async candidate => {
					closedUnowned.push(candidate);
					return true;
				}),
			};
			await deleteSession(unownedStub, aliasFile, undefined, async () => {});
			expect(unownedRunningSpy).toHaveBeenCalledTimes(1);
			expect(closedUnowned).toEqual([aliasFile]);

			// Already-closed canonical tab still exiting: delete invoked with alias must wait for canonical exit
			// before deleting stored files, without duplicating closeSessionTab calls.
			const canonicalExit = Promise.withResolvers<void>();
			const exitingByPath = new Map<string, Promise<void>>([[canonicalFile, canonicalExit.promise]]);
			const closedExiting: string[] = [];
			const exitingStub: SessionTabs = {
				...idleStub,
				sessionOwner: () => null,
				sessionRunning: vi.fn(() => false),
				closeSessionTab: vi.fn(async candidate => {
					closedExiting.push(candidate);
					return true;
				}),
				whenSessionExited: candidate => exitingByPath.get(candidate) ?? Promise.resolve(),
			};
			let deleted = false;
			const pendingDelete = deleteSession(exitingStub, aliasFile, undefined, async () => {
				deleted = true;
			});
			await new Promise(resolve => setTimeout(resolve, 20));
			expect(closedExiting).toEqual([aliasFile]);
			expect(deleted).toBe(false);
			canonicalExit.resolve();
			await pendingDelete;
			expect(deleted).toBe(true);
		} finally {
			await fs.rm(base, { recursive: true, force: true });
		}
	});

	it("retains the fence until both concurrent deletes finish and releases it after failure", async () => {
		const { fake } = tabs(true);
		const first = Promise.withResolvers<void>();
		const second = Promise.withResolvers<void>();
		const bothEntered = Promise.withResolvers<void>();
		let entered = 0;
		const storage = (gate: Promise<void>) => async () => {
			if (++entered === 2) bothEntered.resolve();
			await gate;
		};
		const a = deleteSession(fake, "/s/shared.jsonl", undefined, storage(first.promise));
		const b = deleteSession(fake, "/s/shared.jsonl", undefined, storage(second.promise));
		const rejected = expect(b).rejects.toThrow("storage refused");
		try {
			await bothEntered.promise;
			first.resolve();
			await a;
			expect(sessionDeleteInProgress("/s/shared.jsonl")).toBe(true);
			second.reject(new Error("storage refused"));
			await rejected;
			expect(sessionDeleteInProgress("/s/shared.jsonl")).toBe(false);
		} finally {
			first.resolve();
			second.reject(new Error("storage refused"));
			await Promise.allSettled([a, b]);
		}
	});
});

describe("recordSessionDelete", () => {
	it("writes one line per delete: the device, the file's name, and the outcome or the refusal", async () => {
		const lines: Array<{ outcome: string; details: Record<string, string> }> = [];
		setSessionDeleteLog((outcome, details) => lines.push({ outcome, details }));
		await recordSessionDelete({ sessionPath: "/home/u/.omp/agent/sessions/x/2026_abc.jsonl" }, async () => {});
		const refused = await recordSessionDelete(
			{ sessionPath: "C:\\Users\\admin\\.omp\\sessions\\b.jsonl", device: "desk", by: "mac" },
			async () => {
				throw codedError("session_running", "Session is currently running");
			},
		).catch((error: unknown) => error);
		expect(ipcErrorCode(refused)).toBe("session_running");
		const failed = await recordSessionDelete({ sessionPath: "/s/f.jsonl" }, async () => {
			throw new Error("disk full");
		}).catch((error: unknown) => error);
		expect(failed).toBeInstanceOf(Error);
		expect(lines).toEqual([
			{ outcome: "deleted", details: { device: "local", session: "2026_abc.jsonl" } },
			{ outcome: "refused", details: { device: "desk", by: "mac", session: "b.jsonl", reason: "session_running" } },
			{ outcome: "failed", details: { device: "local", session: "f.jsonl", reason: "disk full" } },
		]);
		setSessionDeleteLog(null);
	});
});

it("keeps the local file when a late handoff answer names a superseded transfer", async () => {
	const session = "/s/reused.jsonl";
	const removeStored = vi.fn(async () => {});
	const io: HandOffDeps = {
		request: async <T>(_host: string, method: string) => {
			if (method === "sessions.handoff.folder") return { folder: "/project" } as T;
			if (method === "sessions.handoff.commit") {
				// Another transfer holds this path before the first host's confirmation arrives.
				const [first] = deletedSessions().pendingHandoffs();
				deletedSessions().settleHandoff(session, first!.id, "abort", { state: "aborted" });
				deletedSessions().beginHandoff(session, "replacement", "other-host");
				return { sessionPath: "/host/old.jsonl" } as T;
			}
			return { state: "moved", sessionPath: "/host/old.jsonl" } as T;
		},
		recordedCwd: async () => "/project",
		origin: async () => null,
		parts: async () => [],
		removeStored,
		relist: () => {},
	};
	await expect(handOffSession(tabs(true).fake, session, "host", io)).rejects.toThrow("[handoff_pending]");
	expect(removeStored).not.toHaveBeenCalled();
	expect(deletedSessions().pendingHandoffs()).toEqual([expect.objectContaining({ id: "replacement" })]);
});
