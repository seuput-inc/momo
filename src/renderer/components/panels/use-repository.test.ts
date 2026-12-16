import { parseHTML } from "linkedom";
import { act, createElement } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { TabRpc } from "../../lib/tab-rpc";
import { createDomRoot } from "../../test-support/dom-fixture";
import { pollFingerprint, readFingerprint, useRepository } from "./use-repository";

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});

const { createRoot } = await import("react-dom/client");

/** A tab whose fingerprint reads wait until the test answers them, oldest first; `null` fails one. */
function fakeTab() {
	const waiting: Array<(response: unknown) => void> = [];
	const getGitFingerprint = vi.fn(
		(_root?: string) =>
			new Promise(resolve => {
				waiting.push(resolve);
			}),
	);
	const getGitChanges = vi.fn(async () => ({
		success: true,
		data: { isRepo: false, root: null, base: null, files: [], truncated: false },
	}));
	const answer = (fingerprint: string | null) =>
		waiting.shift()?.(
			fingerprint === null ? { success: false, error: "failed" } : { success: true, data: { fingerprint } },
		);
	const rpc = { getGitFingerprint, getGitChanges } as unknown as TabRpc;
	return { rpc, getGitFingerprint, getGitChanges, answer };
}

describe("pollFingerprint", () => {
	it("shares one request among the polls of a tab that ask together, and asks again once it settled", async () => {
		const tab = fakeTab();
		const first = pollFingerprint(tab.rpc, "/w");
		const joined = pollFingerprint(tab.rpc, "/w");
		const rootless = pollFingerprint(tab.rpc, null);
		expect(tab.getGitFingerprint.mock.calls).toEqual([["/w"], [undefined]]);
		tab.answer("one");
		tab.answer("two");
		expect([await first, await joined, await rootless]).toEqual(["one", "one", "two"]);
		const next = pollFingerprint(tab.rpc, "/w");
		expect(tab.getGitFingerprint).toHaveBeenCalledTimes(3);
		tab.answer("three");
		expect(await next).toBe("three");
	});

	it("keeps tabs apart, and an explicit read never joins a poll in flight", async () => {
		const tab = fakeTab();
		const other = fakeTab();
		const poll = pollFingerprint(tab.rpc, "/w");
		const elsewhere = pollFingerprint(other.rpc, "/w");
		const explicit = readFingerprint(tab.rpc, "/w");
		expect(tab.getGitFingerprint).toHaveBeenCalledTimes(2);
		expect(other.getGitFingerprint).toHaveBeenCalledTimes(1);
		tab.answer("before");
		tab.answer("after");
		other.answer("other");
		expect([await poll, await explicit, await elsewhere]).toEqual(["before", "after", "other"]);
	});

	it("answers null to every poll that shared a failed read, and the next poll asks again", async () => {
		const tab = fakeTab();
		const polls = [pollFingerprint(tab.rpc, null), pollFingerprint(tab.rpc, null)];
		tab.answer(null);
		expect(await Promise.all(polls)).toEqual([null, null]);
		const thrown = fakeTab();
		thrown.getGitFingerprint.mockImplementationOnce(async () => {
			throw new Error("link dropped");
		});
		expect(await pollFingerprint(thrown.rpc, null)).toBeNull();
		const retry = pollFingerprint(thrown.rpc, null);
		thrown.answer("back");
		expect(await retry).toBe("back");
		expect(thrown.getGitFingerprint).toHaveBeenCalledTimes(2);
	});
});

/** The work rail and the work summary of one tab: two readers of the same checkout. */
function Surfaces({ rpc }: { rpc: TabRpc }) {
	useRepository(rpc);
	useRepository(rpc);
	return null;
}

describe("useRepository", () => {
	let root: Root | undefined;
	afterEach(async () => {
		await act(async () => root?.unmount());
		root = undefined;
	});

	it("reads one fingerprint for the work rail and the work summary of the same tab", async () => {
		const tab = fakeTab();
		({ root } = createDomRoot(document as unknown as Document, createRoot));
		await act(async () => root?.render(createElement(Surfaces, { rpc: tab.rpc })));
		expect(tab.getGitFingerprint).toHaveBeenCalledTimes(1);
		await act(async () => tab.answer("one"));
		// Each surface keeps its own list: both read it once the shared fingerprint lands.
		expect(tab.getGitChanges).toHaveBeenCalledTimes(2);
		expect(tab.getGitFingerprint).toHaveBeenCalledTimes(1);
	});
});
