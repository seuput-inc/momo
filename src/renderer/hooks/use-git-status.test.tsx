/**
 * useGitStatus: one read of the active tab's git status at a time. A tick of the
 * 2.5 s poll while a read is out (a large checkout during a build) asks nothing,
 * and a refresh asked for meanwhile runs once after it.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { RpcGitStatus } from "../../shared/rpc-types";
import { resetTabRoute } from "../lib/tab-routing";
import { useSessionStore } from "../stores/session";
import { useTabsStore } from "../stores/tabs";
import { useGitStatus } from "./use-git-status";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});

const POLL_MS = 2500;

/** Each read waits until the test answers it, in the order asked. */
const pending: Array<(branch: string) => void> = [];
const getGitStatus = vi.fn(() => {
	const { promise, resolve } = Promise.withResolvers<{ success: true; data: RpcGitStatus }>();
	pending.push(branch => resolve({ success: true, data: { isRepo: true, branch } as unknown as RpcGitStatus }));
	return promise;
});
let shown: ReturnType<typeof useGitStatus> | null = null;

function Dialog() {
	shown = useGitStatus();
	return null;
}

let root: Root;

beforeEach(() => {
	vi.useFakeTimers();
	pending.length = 0;
	getGitStatus.mockClear();
	shown = null;
	Object.defineProperty(document, "visibilityState", { value: "visible", configurable: true });
	Reflect.set(window, "omp", { rpc: { getGitStatus } });
	resetTabRoute();
	useTabsStore.setState({ activeTabId: "tab-1" });
	useSessionStore.setState({ cwd: "/repo", isStreaming: false });
	root = createRoot(document.createElement("div") as unknown as Element);
});

afterEach(async () => {
	await act(async () => root.unmount());
	useTabsStore.getState().reset();
	useSessionStore.setState({ cwd: "", isStreaming: false });
	resetTabRoute();
	vi.useRealTimers();
});

const branch = () => (shown?.status as { branch?: string } | null)?.branch;

describe("useGitStatus", () => {
	it("asks nothing on a tick while a read is out, and polls again once it answered", async () => {
		await act(async () => root.render(<Dialog />));
		expect(getGitStatus).toHaveBeenCalledTimes(1);
		// A slow read spans several ticks: none of them stacks another read behind it.
		await act(async () => {
			await vi.advanceTimersByTimeAsync(POLL_MS * 4);
		});
		expect(getGitStatus).toHaveBeenCalledTimes(1);
		await act(async () => pending.shift()?.("main"));
		expect(branch()).toBe("main");
		await act(async () => {
			await vi.advanceTimersByTimeAsync(POLL_MS);
		});
		expect(getGitStatus).toHaveBeenCalledTimes(2);
	});

	it("runs the refreshes asked for while a read is out once, after it", async () => {
		await act(async () => root.render(<Dialog />));
		expect(getGitStatus).toHaveBeenCalledTimes(1);
		// A run ends and the dialog asks too, while the first read is still out.
		await act(async () => useSessionStore.setState({ isStreaming: true }));
		await act(async () => useSessionStore.setState({ isStreaming: false }));
		await act(async () => {
			shown?.refresh();
			shown?.refresh();
		});
		expect(getGitStatus).toHaveBeenCalledTimes(1);
		await act(async () => pending.shift()?.("before-the-run"));
		expect(getGitStatus).toHaveBeenCalledTimes(2);
		await act(async () => pending.shift()?.("after-the-run"));
		expect(branch()).toBe("after-the-run");
		expect(getGitStatus).toHaveBeenCalledTimes(2);
	});
});
