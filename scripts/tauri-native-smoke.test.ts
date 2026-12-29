import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { requireCleanQuit } from "./tauri-native-smoke";

vi.mock("../e2e/harness", () => ({}));

beforeEach(() => {
	vi.useFakeTimers();
});
afterEach(() => {
	vi.useRealTimers();
});

it("releases the quit timer as soon as the native app exits", async () => {
	await requireCleanQuit(Promise.resolve(0));
	expect(vi.getTimerCount()).toBe(0);
	for (const code of [1, null]) {
		await expect(requireCleanQuit(Promise.resolve(code))).rejects.toThrow("did not quit cleanly");
		expect(vi.getTimerCount()).toBe(0);
	}
});

it("still fails after 15 seconds if the native app never exits", async () => {
	const quit = requireCleanQuit(new Promise(() => {}));
	const failed = expect(quit).rejects.toThrow("did not quit cleanly");
	await vi.advanceTimersByTimeAsync(14_999);
	expect(vi.getTimerCount()).toBe(1);
	await vi.advanceTimersByTimeAsync(1);
	await failed;
});
