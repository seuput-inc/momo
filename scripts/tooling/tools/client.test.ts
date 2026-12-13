import { afterEach, expect, it, vi } from "vitest";
import { hub } from "../core/hub";
import { ToolsClient } from "./client";

afterEach(() => {
	vi.restoreAllMocks();
	vi.useRealTimers();
});

it("fires a replaced timer only once and releases the rest even when close fails", () => {
	vi.useFakeTimers();
	const connection = hub();
	const open = vi.spyOn(connection, "open").mockImplementation(() => {});
	const call = vi.spyOn(connection, "call").mockReturnValue({});
	const close = vi.spyOn(connection, "close").mockImplementation(() => {});
	// Only the timer items of a manually driven tools instance run here.
	const client = new ToolsClient({ opts: { manual: true } } as ConstructorParameters<typeof ToolsClient>[0]);
	client.state();
	const [id, , , handler] = open.mock.calls[0];
	const initial = vi.getTimerCount();
	handler.item({ k: "timer", timer: 4, ms: 5 });
	handler.item({ k: "timer", timer: 4, ms: 10 });
	vi.advanceTimersByTime(5);
	expect(call).toHaveBeenCalledTimes(1);
	vi.advanceTimersByTime(5);
	expect(call).toHaveBeenLastCalledWith(id, "fire", { timer: 4, now: Date.now() });
	expect(call).toHaveBeenCalledTimes(2);
	handler.item({ k: "timer", timer: 7, ms: 30 });
	call.mockImplementationOnce(() => {
		throw new Error("offline");
	});
	expect(() => client.close()).toThrow("offline");
	expect(close).toHaveBeenCalledWith(id);
	expect(vi.getTimerCount()).toBe(initial);
});
