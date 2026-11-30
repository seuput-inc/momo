/**
 * R14-10: The auto-fallback switch (a provider error on a live tab) reads the tab's history through the same
 * `readHistoryForSwitch` as a direct switch, for every tab state: a 429 that left the tab in `error` must not switch
 * it to another account with no history. Runs the real handler from `ipc.ts` (`sidecarPool.onAcquire`) against stubs.
 */
import { EventEmitter } from "node:events";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { transformSync } from "esbuild";
import { describe, expect, it } from "vitest";
import { ipcBackendsEqual } from "../shared/account-channels";
import { classifyFallbackTrigger } from "./accounts-bridge";
import * as selection from "./tab-account-selection";

function loadFallbackHandler(inputs: Record<string, unknown>): void {
	const source = readFileSync(join(__dirname, "ipc.ts"), "utf8");
	const start = source.indexOf("sidecarPool.onAcquire =");
	const end = source.indexOf("// Sessions of this computer that share");
	expect(start).toBeGreaterThan(0);
	expect(end).toBeGreaterThan(start);
	const { code } = transformSync(source.slice(start, end), { loader: "ts" });
	new Function(...Object.keys(inputs), code)(...Object.values(inputs));
}

describe("auto-fallback history read", () => {
	it("R14-10: a tab a 429 left in error is read (and the switch refused) before any other-account apply", async () => {
		let snapshots = 0;
		const replacements: unknown[] = [];
		const sidecar = Object.assign(new EventEmitter(), {
			accountId: "acc_a",
			backend: { kind: "provider_cli", provider: "codex" },
			status: "ready",
			model: "test",
			sessionPath: "A.jsonl",
			snapshotHistoryForSwitch: async () => {
				snapshots++;
				return { ok: false as const, error: "Cannot read existing conversation" };
			},
			applyAccountSelection: (selectionArg: unknown) => {
				replacements.push(selectionArg);
				return true;
			},
		});
		const sidecarPool: { onAcquire: ((tab: string, sidecar: unknown) => void) | null } & Record<string, unknown> = {
			tabWindows: () => [],
			tabInventory: () => [],
			onAcquire: null,
		};
		const attach = { attachSidecar() {} };
		loadFallbackHandler({
			sidecarPool,
			autopilot: attach,
			desktopSlot: attach,
			deps: {
				accountsBridge: {
					selectNextFallback: () => ({
						accountId: "acc_b",
						backend: { kind: "direct_api", provider: "anthropic" },
						modelId: "test",
						modelSpec: "test",
						env: {},
					}),
				},
			},
			ipcBackendsEqual,
			classifyFallbackTrigger,
			writeRuntimeLog: () => {},
			runTabSelectionSerialized: selection.runTabSelectionSerialized,
			currentCommittedSelectionVersion: selection.currentCommittedSelectionVersion,
			bumpCommittedSelectionVersion: selection.bumpCommittedSelectionVersion,
			readHistoryForSwitch: selection.readHistoryForSwitch,
		});
		sidecarPool.onAcquire?.("tab-r14-fallback", sidecar);
		let release: () => void = () => {};
		const blocker = selection.runTabSelectionSerialized(
			"tab-r14-fallback",
			() => new Promise<void>(resolve => (release = resolve)),
		);
		await new Promise(resolve => setTimeout(resolve, 1));
		sidecar.emit("promptResult", { error: "429", sessionSettled: true, id: "prompt1" });
		sidecar.status = "error";
		release();
		await blocker;
		await selection.runTabSelectionSerialized("tab-r14-fallback", () => {});
		expect(snapshots).toBe(1);
		expect(replacements).toHaveLength(0);
	});
});
