import { parseHTML } from "linkedom";
import { act } from "react";
import { expect, it, vi } from "vitest";
import { BOTS_COMMAND, ITEMS_V2_CHANGED, ROOM_LIVE, type RoomApproval } from "../shared/bots";
import { createOmpApi } from "../shared/omp-api";
import * as dialogs from "./lib/on-demand-dialogs";

const { document, window, Event, CustomEvent, HTMLElement, Element, Node } = parseHTML(
	'<html data-platform="win32"><body></body></html>',
);
Object.assign(globalThis, {
	document,
	window,
	Event,
	CustomEvent,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
	requestAnimationFrame: (cb: () => void) => setImmediate(cb),
	cancelAnimationFrame: clearImmediate,
	location: new URL("https://momo.test/"),
});

vi.mock("./components/layout/AppShell", () => ({ AppShell: () => null }));

const { createRoot } = await import("react-dom/client");
const { App } = await import("./App");
const { createDomRoot, mountWithI18n, dispatch } = await import("./test-support/dom-fixture");

it("shows a group move and submits the reviewed token before user-opened dialogs load", async () => {
	const { root, container } = createDomRoot(document, createRoot);
	const pending = new Promise<never>(() => {});
	const loading = vi.spyOn(dialogs, "loadOnDemandDialogs").mockReturnValue(pending);
	const listeners = new Map<string, Set<(payload: unknown) => void>>();
	const command = vi.fn().mockResolvedValue({});
	const api = createOmpApi({
		invoke: (channel, ...args) => (channel === BOTS_COMMAND ? command(...args) : pending),
		send: () => {},
		on(channel, listener) {
			const set = listeners.get(channel) ?? new Set();
			listeners.set(channel, set);
			set.add(listener);
			return () => set.delete(listener);
		},
	});
	Reflect.set(window, "omp", api);
	const plan: RoomApproval = {
		id: "crew",
		name: "Crew",
		source: "local",
		target: "Studio",
		token: "submitted",
		mapping: { a: "a" },
		leader: "a",
		paused: [],
		release: [],
		moveBots: ["a"],
		moving: [{ id: "a", name: "River" }],
		remoteMembers: [],
		workers: [],
		schedules: [],
		warnings: [],
		blockers: [],
		ready: false,
		expiresAt: Date.now() + 600_000,
	};
	const emit = async (channel: string, payload: unknown) => {
		await act(async () => {
			for (const notify of listeners.get(channel) ?? []) notify(payload);
		});
		await act(() => vi.dynamicImportSettled());
	};
	try {
		await mountWithI18n(root, <App desktopBar={null} />);
		expect(loading).toHaveBeenCalled();
		expect(command).toHaveBeenCalledExactlyOnceWith({ action: "roomTransfer", step: "approval" });
		expect(document.querySelector('[role="dialog"]')).toBeNull();
		command.mockResolvedValueOnce({ roomApproval: plan });
		await emit(ITEMS_V2_CHANGED, { device: null, reseed: false });
		const approve = () =>
			[...document.querySelectorAll("button")].find(button => button.textContent === "Approve move");
		expect(document.querySelector('[role="dialog"]')?.textContent).toContain("Waiting for the current conversation");
		expect(approve()).toBeUndefined();
		await emit(ROOM_LIVE, { room: plan.id, ended: ["a"], device: "peer" });
		expect(command).toHaveBeenCalledTimes(2);
		// BotRoom's watched turn can finish before the item feed catches up.
		command.mockResolvedValueOnce({ roomApproval: { ...plan, token: "reviewed", ready: true } });
		await emit(ROOM_LIVE, { room: plan.id, ended: ["a"] });
		command.mockResolvedValueOnce({
			roomTransfer: { phase: "moved", token: "reviewed", warnings: [], blockers: [] },
		});
		const button = approve();
		if (!button) throw Error("The reviewed group move was not shown");
		await dispatch(button, new Event("click", { bubbles: true, cancelable: true }));
		expect(command.mock.calls.filter(([request]) => request.step === "approve")).toEqual([
			[{ action: "roomTransfer", step: "approve", token: "reviewed" }],
		]);
		expect(approve()).toBeUndefined();
	} finally {
		await act(async () => root.unmount());
		container.remove();
		loading.mockRestore();
		Reflect.deleteProperty(window, "omp");
	}
});
