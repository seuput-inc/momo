/** `CoreRelaySocket` against a fake core: the socket is the core's, this side only orders and routes its events. */
import { beforeEach, describe, expect, it, vi } from "vitest";

const fake = vi.hoisted(() => ({
	listener: null as ((data: unknown) => void) | null,
	calls: [] as Array<{
		params: { socket: number; target: string };
		signal: AbortSignal;
		answer: PromiseWithResolvers<unknown>;
	}>,
	pushes: [] as Array<[string, unknown]>,
}));

vi.mock("../core/process", () => ({
	core: () => ({
		on: (_event: string, listener: (data: unknown) => void) => {
			fake.listener = listener;
			return () => {};
		},
		call: (_method: string, params: { socket: number; target: string }, options: { signal: AbortSignal }) => {
			const answer = Promise.withResolvers<unknown>();
			fake.calls.push({ params, signal: options.signal, answer });
			return answer.promise;
		},
		push: (method: string, params: unknown) => fake.pushes.push([method, params]),
	}),
}));

const { CoreRelaySocket } = await import("./relay-socket");
const TARGET = "ws://127.0.0.1:9333/ext?token=abcdefghijklmnop";

function opened() {
	const socket = new CoreRelaySocket(TARGET);
	const call = fake.calls.at(-1);
	if (!call) throw new Error("no open");
	const frames: string[] = [];
	const ends: boolean[] = [];
	socket.onMessage(data => frames.push(data));
	socket.onClose(lost => ends.push(lost));
	const say = (event: object) => fake.listener?.({ socket: call.params.socket, ...event });
	return { socket, call, frames, ends, say };
}

beforeEach(() => {
	fake.calls.length = 0;
	fake.pushes.length = 0;
});

describe("CoreRelaySocket", () => {
	it("asks the core to dial the vetted target and holds what it says until the open is answered", async () => {
		const { socket, call, frames, ends, say } = opened();
		expect(call.params.target).toBe(TARGET);
		expect(() => socket.send("early")).toThrow("not open");
		say({ kind: "message", data: "first" });
		expect(frames).toEqual([]);
		call.answer.resolve(null);
		await socket.ready;
		expect(socket.isOpen).toBe(true);
		expect(frames).toEqual(["first"]);

		socket.send("frame");
		expect(fake.pushes).toEqual([["remotebytes.relaySend", { socket: call.params.socket, data: "frame" }]]);
		say({ kind: "close" });
		expect(socket.isOpen).toBe(false);
		expect(ends).toEqual([false]);
		say({ kind: "message", data: "after" });
		expect(frames).toEqual(["first"]);
	});

	it("rejects ready and ends when the relay does not answer", async () => {
		const { socket, call, ends } = opened();
		call.answer.reject(new Error("[relay_unavailable] no"));
		await expect(socket.ready).rejects.toThrow("did not answer");
		expect(ends).toEqual([false]);
	});

	it("a close while dialing cancels the open, and a socket the core opened anyway is closed", async () => {
		const { socket, call, ends } = opened();
		socket.close();
		expect(call.signal.aborted).toBe(true);
		await expect(socket.ready).rejects.toThrow("closed");
		expect(ends).toEqual([false]);
		call.answer.resolve(null);
		await Promise.resolve();
		await Promise.resolve();
		expect(fake.pushes).toEqual([["remotebytes.relayClose", { socket: call.params.socket }]]);
		expect(socket.isOpen).toBe(false);
	});

	it("closing an open socket tells the core once", async () => {
		const { socket, call, ends } = opened();
		call.answer.resolve(null);
		await socket.ready;
		socket.close();
		socket.close();
		expect(fake.pushes).toEqual([["remotebytes.relayClose", { socket: call.params.socket }]]);
		expect(ends).toEqual([false]);
	});
});
