/**
 * Whether a tab's omp has finished starting, as the tab list knows it. A command for a tab that is still starting
 * waits behind this (tab-runtime.ts) instead of failing, so a new session's composer works at once and its first
 * message leaves when the omp is ready (AGENTS.md › No loading screens). It has no runtime imports: tabs.ts
 * installs the gate and tab-runtime.ts reads it, and those two import each other through the stores.
 */

import { codedError } from "../../shared/ipc-error-codes";
import type { SessionTab } from "./tabs";

let lookup: (tabId: string) => SessionTab | undefined = () => undefined;

export function installTabLookup(next: typeof lookup): void {
	lookup = next;
}

/** The tab list knows the selected backend before the first get_state arrives. */
export function tabForCommand(tabId: string): SessionTab | undefined {
	return lookup(tabId);
}

/** The longest a command waits for a starting omp before it goes out anyway (and fails the way it always did). */
export const READY_WAIT_CAP_MS = 120_000;

type Gate = (tabId: string) => Promise<void> | null;

let gate: Gate = () => null;

/** tabs.ts: resolves once the tab is no longer starting (null when it is not starting now). */
export function installTabReadyGate(next: Gate): void {
	gate = next;
}

export function tabReady(tabId: string): Promise<void> | null {
	return gate(tabId);
}

// The RPC client returns the transport's promise unchanged. Associate the actual
// wait with that attempt so concurrent sends cannot start one another's clocks.
const heldTurns = new WeakMap<Promise<unknown>, Promise<void>>();

/** When a tab's compaction before a model switch ended, `Infinity` while it runs. It takes the time it takes. */
export const compactedUntil = new Map<string | null, number>();

export function deferTurn<T>(tabId: string, ready: Promise<void>, dispatch: () => Promise<T>): Promise<T> {
	// One bound for the entire selection flush and startup, independent of the
	// receipt clock. A late selection must never dispatch an abandoned prompt.
	const limit = Promise.withResolvers<void>();
	const since = Date.now();
	let timer: ReturnType<typeof setTimeout>;
	const wait = (left: number) => {
		timer = setTimeout(() => {
			const more = Math.max(since, compactedUntil.get(tabId) ?? 0) + READY_WAIT_CAP_MS - Date.now();
			if (more > 0) wait(Math.min(more, READY_WAIT_CAP_MS));
			else limit.reject(codedError("sidecar_not_ready", "The session did not become ready for the turn"));
		}, left);
	};
	wait(READY_WAIT_CAP_MS);
	const gate = Promise.race([ready, limit.promise]).finally(() => clearTimeout(timer));
	const reply = gate.then(dispatch);
	heldTurns.set(reply, gate);
	return reply;
}

export function turnGate(reply: Promise<unknown>): Promise<void> | undefined {
	return heldTurns.get(reply);
}
