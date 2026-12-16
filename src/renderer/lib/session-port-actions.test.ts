/**
 * The 30 s poll reads every tab the sidebar holds: an answer equal to what the tab holds leaves `byTab` as it is, so
 * no row subscribed to it draws again; a new answer and a failed one behave as before.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SessionPortProcess } from "../../shared/rpc-types";
import { useSessionPortsStore } from "../stores/session-ports";
import { endSessionPort, readSessionPorts } from "./session-port-actions";

const globals = globalThis as Record<string, unknown>;
const commandForTab = vi.fn();

const server = (ports: number[], pid = 41): SessionPortProcess => ({ pid, startedMs: 1_000, name: "node", ports });

/** Answers each tab's read with `data`, a fresh copy each time as the transport would. */
function answering(data: (tabId: string) => unknown): void {
	commandForTab.mockImplementation(async (tabId: string) => ({
		success: true,
		data: JSON.parse(JSON.stringify(data(tabId))) as unknown,
	}));
}

beforeEach(() => {
	globals.window = { omp: { rpc: { commandForTab } } };
});

afterEach(() => {
	delete globals.window;
	commandForTab.mockReset();
	useSessionPortsStore.getState().reset();
});

describe("reading a tab's listening ports", () => {
	it("keeps the store as it is when every tab answers what it holds", async () => {
		answering(tabId => (tabId === "t1" ? [server([3000, 9229])] : []));
		await Promise.all([readSessionPorts("t1"), readSessionPorts("t2")]);
		const held = useSessionPortsStore.getState().byTab;
		expect(held).toEqual({ t1: [server([3000, 9229])], t2: [] });
		const changed = vi.fn();
		const stop = useSessionPortsStore.subscribe(changed);
		await Promise.all([readSessionPorts("t1"), readSessionPorts("t2")]);
		stop();
		expect(useSessionPortsStore.getState().byTab).toBe(held);
		expect(changed).not.toHaveBeenCalled();
		expect(commandForTab).toHaveBeenCalledTimes(4);
	});

	it("takes an answer that differs in a port, a process or its start", async () => {
		answering(() => [server([3000])]);
		await readSessionPorts("t1");
		for (const next of [[server([3001])], [server([3000], 42)], [{ ...server([3000]), startedMs: 2_000 }], []]) {
			const before = useSessionPortsStore.getState().byTab;
			answering(() => next);
			await readSessionPorts("t1");
			const after = useSessionPortsStore.getState().byTab;
			expect(after).not.toBe(before);
			expect(after.t1).toEqual(next);
		}
	});

	it("keeps what was known when a read fails", async () => {
		answering(() => [server([5173])]);
		await readSessionPorts("t1");
		const held = useSessionPortsStore.getState().byTab;
		commandForTab.mockResolvedValueOnce({ success: false, error: "gone" });
		await readSessionPorts("t1");
		commandForTab.mockRejectedValueOnce(new Error("link down"));
		await readSessionPorts("t1");
		expect(useSessionPortsStore.getState().byTab).toBe(held);
	});

	it("reads the tab anew after ending one of its processes, never joining a read begun before the end", async () => {
		const listening = server([3000]);
		let answerEarly: ((value: unknown) => void) | undefined;
		commandForTab.mockImplementation(async (_tabId: string, command: { type: string }) => {
			if (command.type === "end_session_port") return { success: true, data: { ended: true } };
			if (!answerEarly) {
				return new Promise(resolve => {
					answerEarly = resolve;
				});
			}
			return { success: true, data: [] };
		});
		const early = readSessionPorts("t1");
		await vi.waitFor(() => expect(commandForTab).toHaveBeenCalledTimes(1));
		const ending = endSessionPort("t1", listening);
		await vi.waitFor(() => expect(commandForTab).toHaveBeenCalledTimes(2));
		answerEarly?.({ success: true, data: [listening] });
		await early;
		expect(await ending).toBe(true);
		expect(commandForTab.mock.calls.map(([, command]) => (command as { type: string }).type)).toEqual([
			"get_session_ports",
			"end_session_port",
			"get_session_ports",
		]);
		expect(useSessionPortsStore.getState().byTab.t1).toEqual([]);
	});
});
