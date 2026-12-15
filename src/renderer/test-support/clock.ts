import { setImmediate as nextTurn } from "node:timers/promises";
import { act } from "react";
import { vi } from "vitest";

// The frame queue stays independent of a test's virtual timeout clock.
export const requestFrame = (callback: () => void) => setImmediate(callback);

export function useTimeoutClock(): void {
	vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
}

/** Run the component's timers and the promise continuations they start inside one React update. */
export async function advance(ms: number): Promise<void> {
	await act(async () => {
		await vi.advanceTimersByTimeAsync(ms);
	});
}

/** The linkedom harness schedules a frame with setImmediate. Let it and React's pending work finish. */
export async function flush(): Promise<void> {
	await act(async () => nextTurn());
}

/** Give harnesses that schedule frames with setTimeout(0) one turn of the timeout clock. */
export async function flushTimeout(): Promise<void> {
	await act(async () => {
		const { promise, resolve } = Promise.withResolvers<void>();
		setTimeout(resolve, 0);
		await promise;
	});
}
