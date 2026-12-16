import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type * as ShellMode from "../../../hooks/use-shell-mode";
import { resetHardwareKeyboardForTests } from "../../../lib/hardware-keyboard";
import { loadDraft } from "./draft-persistence";
import { cleanup, mount, typeInto, unmount } from "./InputArea.test-harness";

/** The page's localStorage, in place before InputArea reads it at import. */
const storage = vi.hoisted(() => {
	const items = new Map<string, string>();
	const fake = {
		getItem: (key: string) => items.get(key) ?? null,
		setItem: (key: string, value: string) => void items.set(key, value),
		removeItem: (key: string) => void items.delete(key),
		clear: () => items.clear(),
		key: () => null,
		get length() {
			return items.size;
		},
	};
	(globalThis as Record<string, unknown>).localStorage = fake;
	return items;
});

/** The input the shell reports: touch (a phone or tablet) or none (the desktop). */
const input = vi.hoisted(() => ({ current: "touch" as "touch" | null }));
vi.mock("../../../hooks/use-shell-mode", async importOriginal => ({
	...(await importOriginal<typeof ShellMode>()),
	useShellInput: () => input.current,
}));

beforeEach(() => {
	input.current = "touch";
	resetHardwareKeyboardForTests();
});

afterEach(async () => {
	await cleanup();
	storage.clear();
});

describe("the draft when the composer leaves the screen", () => {
	it("is saved at once when the composer unmounts before its pause-save ran (a crash at the root, web-boot's stale-page reload)", async () => {
		await mount();
		await typeInto("half a thought");
		const saved = () => loadDraft(localStorage, { session: "local|session|s1" }, Number.POSITIVE_INFINITY)?.text;
		// Unmounted within the save's pause: nothing is in storage yet.
		expect(saved()).toBeUndefined();
		await unmount();
		expect(saved()).toBe("half a thought");
		// Filed under the session's own entry, not one entry holding every draft.
		expect(storage.get("omp.composerDraft:local|session|s1")).toBe("half a thought");
	});
});
