/**
 * A tab waiting for an account has no omp behind it: the Preview's start page reads none of its ports
 * (`useSessionPortsPoll`) and a surface showing its children asks no live review (`useLiveReview`) until the account
 * is bound, when both read again.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useSessionPortsPoll } from "../stores/session-ports";
import { useTabsStore } from "../stores/tabs";
import { useLiveReview } from "./use-live-review";

const { document, window, Element } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, { document, window, Element, IS_REACT_ACT_ENVIRONMENT: true });

const readSessionPorts = vi.hoisted(() => vi.fn(async (_tabId: string) => undefined));
vi.mock("../lib/session-port-actions", () => ({ readSessionPorts }));
const command = vi.hoisted(() => vi.fn(async (_command: unknown) => ({ success: true })));
vi.mock("../lib/tab-rpc", () => {
	const rpc = { command };
	return { useTabRpc: () => rpc };
});

let root: Root;

function Probe() {
	useSessionPortsPoll(["t1"]);
	useLiveReview("t1", true);
	return null;
}

function seed(needsAccount: boolean): void {
	useTabsStore.setState({
		tabs: [
			{ id: "t1", cwd: "/p", status: "waiting", title: "t1", ...(needsAccount ? { needsAccount } : {}) } as never,
		],
		activeTabId: "t1",
	});
}

const advance = (ms: number) =>
	act(async () => {
		await vi.advanceTimersByTimeAsync(ms);
	});

beforeEach(() => {
	vi.useFakeTimers();
	readSessionPorts.mockClear();
	command.mockClear();
	Object.defineProperty(document, "visibilityState", { value: "visible", configurable: true });
	root = createRoot(document.createElement("div"));
});

afterEach(() => {
	act(() => root.unmount());
	useTabsStore.getState().reset();
	vi.useRealTimers();
});

describe("a tab waiting for an account", () => {
	it("reads no ports and asks no live review until its account is bound", async () => {
		seed(true);
		act(() => root.render(<Probe />));
		await advance(60_000);
		expect(readSessionPorts).not.toHaveBeenCalled();
		expect(command).not.toHaveBeenCalled();
		act(() => seed(false));
		await advance(2_000);
		expect(readSessionPorts).toHaveBeenCalledWith("t1");
		expect(command).toHaveBeenCalledWith({ type: "agent_control_review", live: true });
	});
});

it("starts and stops live review with the target session's host support", async () => {
	const tab = {
		id: "t1",
		cwd: "/p",
		status: "running",
		kind: "agent",
		unreadDone: false,
		backend: { kind: "direct_api", provider: "open_ai" },
	} as const;
	const seedHost = (supported: boolean) =>
		useTabsStore.setState({
			tabs: [{ ...tab, ...(supported ? { agentControlReview: true as const } : {}) }],
			activeTabId: "t1",
		});
	seedHost(false);
	act(() => root.render(<Probe />));
	await advance(6_000);
	expect(command).not.toHaveBeenCalled();
	act(() => seedHost(true));
	await advance(2_000);
	expect(command).toHaveBeenCalledTimes(1);
	act(() => seedHost(false));
	await advance(6_000);
	expect(command).toHaveBeenCalledTimes(1);
});
