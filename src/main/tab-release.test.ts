import { describe, expect, it } from "vitest";
import type { AutoCloseTurn, HostCloseTurn } from "../shared/ipc-types";
import { closeWindowTab, type TabReleaseDeps } from "./tab-release";
import type { ClientWindow } from "./web/client-window";
import type { FileEditTarget } from "./web/file-edit-reports";

const PAGE: FileEditTarget = { host: 1, device: "phone" };

const win = (id: number): ClientWindow => ({
	webContents: { id, send: () => undefined },
	isDestroyed: () => false,
	once: () => undefined,
	removeListener: () => undefined,
});

function rig(
	options: {
		owns?: boolean;
		viewer?: boolean;
		hosted?: boolean;
		duringExitPolicy?: () => void;
		busy?: boolean;
		canRelease?: (turn?: AutoCloseTurn) => boolean;
		closeHostTurn?: (turn: HostCloseTurn | null) => Promise<boolean>;
		closeHostIfIdle?: () => Promise<boolean>;
	} = {},
) {
	const steps: string[] = [];
	/** What the page's live connections report of the tab, as the core's router keeps it. */
	const page = { dirty: false, busy: options.busy === true };
	const sidecar = { closeHostTurn: options.closeHostTurn, closeHostIfIdle: options.closeHostIfIdle };
	const deps: TabReleaseDeps = {
		sidecarPool: {
			sidecarForTab: () => (options.owns === false ? null : (sidecar as never)),
			windowOfTab: () => win(options.viewer ? -2 : -1),
			detachViewer: (_win, tabId) => {
				if (options.viewer) steps.push(`detach:${tabId}`);
				return options.viewer === true;
			},
			isHostedView: () => options.hosted === true,
			canReleaseTab: (_tabId, turn) => options.canRelease?.(turn) ?? true,
			fileEdits: () => (page.dirty ? "dirty" : "clean"),
			// The core checks the guard in the step that removes the tab.
			releaseTab: (tabId, turn, unlessDirty, rejectIfBusy) => {
				if (unlessDirty && page.dirty) return false;
				if (rejectIfBusy && page.busy) return false;
				steps.push(`release:${tabId}`);
				return options.canRelease?.(turn) ?? true;
			},
		},
		worktreeLifecycle: {
			refreshExitPolicy: async tabId => {
				steps.push(`exit-policy:${tabId}`);
				await Promise.resolve();
				options.duringExitPolicy?.();
			},
		},
		closeTabTerminals: (windowId, tabId) => void steps.push(`terminals:${windowId}:${tabId}`),
	};
	return { deps, steps, page };
}

describe("closeWindowTab", () => {
	it("refreshes the worktree exit policy, closes the window's terminals, then releases the sidecar", async () => {
		const { deps, steps } = rig();
		expect(await closeWindowTab(deps, win(-1), "t1", -1)).toBe(true);
		expect(steps).toEqual(["exit-policy:t1", "terminals:-1:t1", "release:t1"]);
	});

	it("does nothing for a tab the window does not own", async () => {
		const { deps, steps } = rig({ owns: false });
		expect(await closeWindowTab(deps, win(-1), "t1", -1)).toBe(false);
		expect(steps).toEqual([]);
	});

	it("only leaves a tab another window owns", async () => {
		const { deps, steps } = rig({ viewer: true });
		const expected = { pool: 1, entry: 1, turn: 1 };
		expect(await closeWindowTab(deps, win(-1), "t1", -1, undefined, expected)).toBe(false);
		expect(steps).toEqual([]);
		expect(await closeWindowTab(deps, win(-1), "t1", -1)).toBe(true);
		expect(steps).toEqual(["detach:t1"]);
	});

	it("keeps a paired device's worktree out of it: terminals and release only", async () => {
		const { deps, steps } = rig({ hosted: true });
		expect(await closeWindowTab(deps, win(-1), "t1", -1)).toBe(true);
		expect(steps).toEqual(["terminals:-1:t1", "release:t1"]);
	});

	it("keeps the terminal when a newer turn prevents release after the exit-policy read", async () => {
		let currentTurn = 1;
		const { deps, steps } = rig({
			duringExitPolicy: () => ++currentTurn,
			canRelease: expected => expected === undefined || expected.turn === currentTurn,
		});
		const expected = { pool: 1, entry: 1, turn: currentTurn };
		expect(await closeWindowTab(deps, win(-1), "t1", -1, undefined, expected)).toBe(false);
		expect(steps).toEqual(["exit-policy:t1", "release:t1"]);
	});

	it("does not ask the host to close a locally stale turn, even if the host would accept", async () => {
		const { deps, steps } = rig({
			canRelease: () => false,
			closeHostTurn: () => {
				throw new Error("unexpected host close");
			},
		});
		expect(await closeWindowTab(deps, win(-1), "t1", -1, undefined, { pool: 1, entry: 1, turn: 2 })).toBe(false);
		expect(steps).toEqual(["exit-policy:t1"]);
	});

	it("does not ask the host to close a turn while the page names the tab dirty", async () => {
		const { deps, steps, page } = rig({
			closeHostTurn: () => {
				throw new Error("unexpected host close");
			},
		});
		page.dirty = true;
		const expected = { pool: 1, entry: 2, turn: 3, host: { omp: "host-spawn", turn: 7 } };
		expect(await closeWindowTab(deps, win(-1), "t1", -1, PAGE, expected)).toBe(false);
		expect(steps).toEqual(["exit-policy:t1"]);
	});

	it.each(["refused", "dirty", "replaced", "accepted"] as const)(
		"keeps the proxy and terminals until host acceptance and a final local check: %s",
		async outcome => {
			const sent = Promise.withResolvers<HostCloseTurn | null>();
			const reply = Promise.withResolvers<boolean>();
			const expected = { pool: 1, entry: 2, turn: 3, host: { omp: "host-spawn", turn: 7 } };
			const { deps, steps, page } = rig({
				closeHostTurn: turn => {
					sent.resolve(turn);
					return reply.promise;
				},
			});
			const closed = closeWindowTab(deps, win(-1), "t1", -1, PAGE, expected);
			expect(await sent.promise).toEqual(expected.host);
			expect(steps).toEqual(["exit-policy:t1"]);
			if (outcome === "dirty") page.dirty = true;
			if (outcome === "replaced") deps.sidecarPool.sidecarForTab = () => ({}) as never;
			reply.resolve(outcome !== "refused");
			expect(await closed).toBe(outcome === "accepted");
			expect(steps).toEqual(
				outcome === "accepted" ? ["exit-policy:t1", "release:t1", "terminals:-1:t1"] : ["exit-policy:t1"],
			);
		},
	);

	it("keeps the tab when the page turned dirty during the exit-policy read (the core's release check)", async () => {
		const kept = rig({ duringExitPolicy: () => (kept.page.dirty = true) });
		expect(await closeWindowTab(kept.deps, win(-1), "t1", -1, PAGE)).toBe(false);
		expect(kept.steps).toEqual(["exit-policy:t1"]);
		const gone = rig();
		expect(await closeWindowTab(gone.deps, win(-1), "t1", -1, PAGE)).toBe(true);
		expect(gone.steps).toEqual(["exit-policy:t1", "release:t1", "terminals:-1:t1"]);
	});

	it("closes no terminal of a tab the core kept because its page names it dirty at the release", async () => {
		const { deps, steps, page } = rig();
		deps.sidecarPool.fileEdits = () => "clean";
		page.dirty = true;
		expect(await closeWindowTab(deps, win(-1), "t1", -1, PAGE)).toBe(false);
		expect(steps).toEqual(["exit-policy:t1"]);
	});

	it("rejects close and keeps terminals when rejectIfBusy is set and the tab became busy during exit-policy read", async () => {
		const busy = rig({ duringExitPolicy: () => (busy.page.busy = true) });
		expect(await closeWindowTab(busy.deps, win(-1), "t1", -1, undefined, undefined, undefined, true)).toBe(false);
		expect(busy.steps).toEqual(["exit-policy:t1"]);

		const idle = rig();
		expect(await closeWindowTab(idle.deps, win(-1), "t1", -1, undefined, undefined, undefined, true)).toBe(true);
		expect(idle.steps).toEqual(["exit-policy:t1", "release:t1", "terminals:-1:t1"]);
	});

	it("asks the remote host via closeHostIfIdle when rejectIfBusy is set and keeps proxy and terminals on refusal", async () => {
		const remoteBusy = rig({
			hosted: true,
			closeHostIfIdle: async () => {
				remoteBusy.steps.push("host-idle-check");
				return false;
			},
		});
		expect(await closeWindowTab(remoteBusy.deps, win(-1), "t1", -1, undefined, undefined, undefined, true)).toBe(
			false,
		);
		expect(remoteBusy.steps).toEqual(["host-idle-check"]);

		const remoteIdle = rig({
			hosted: true,
			busy: true, // Even if local mirrored state looks stale-busy, remote host already confirmed idle & closed.
			closeHostIfIdle: async () => {
				remoteIdle.steps.push("host-idle-check");
				return true;
			},
		});
		expect(await closeWindowTab(remoteIdle.deps, win(-1), "t1", -1, undefined, undefined, undefined, true)).toBe(
			true,
		);
		expect(remoteIdle.steps).toEqual(["host-idle-check", "release:t1", "terminals:-1:t1"]);
	});
});
