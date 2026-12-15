import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type * as ShellMode from "../../../hooks/use-shell-mode";
import { resetHardwareKeyboardForTests } from "../../../lib/hardware-keyboard";
import { useComposerStore } from "../../../stores/composer";
import { useSessionStore } from "../../../stores/session";
import { useUiStore } from "../../../stores/ui";
import { cleanup, findTextarea, mount, press, propsOf, typeInto } from "./InputArea.test-harness";

/** The input the shell reports: touch (a phone or tablet) or none (the desktop). */
const input = vi.hoisted(() => ({ current: "touch" as "touch" | null }));
vi.mock("../../../hooks/use-shell-mode", async importOriginal => ({
	...(await importOriginal<typeof ShellMode>()),
	useShellInput: () => input.current,
}));

// A tray's claim of the queue an earlier omp left (`queue_take_held`) and the queue read send nothing.
const sent = () => [
	...vi.mocked(window.omp.rpc.prompt).mock.calls,
	...vi
		.mocked(window.omp.rpc.command)
		.mock.calls.map(([command]) => [command])
		.filter(([command]) => command.type !== "get_queue" && command.type !== "queue_take_held"),
];

beforeEach(() => {
	input.current = "touch";
	resetHardwareKeyboardForTests();
});

afterEach(cleanup);

describe("Enter on a touch keyboard", () => {
	it("adds a line and sends nothing; the field asks the keyboard for a return key", async () => {
		await mount();
		await typeInto("first line");
		expect((propsOf(findTextarea()) as Record<string, unknown>).enterKeyHint).toBe("enter");
		const { prevented } = await press("Enter");
		expect(prevented).toBe(false);
		expect(sent()).toEqual([]);
		expect(useComposerStore.getState().draft).toBe("first line");
	});

	it("the Send button sends the draft", async () => {
		await mount();
		await typeInto("first line");
		const send = document.querySelector('button[aria-label="Send"], button[aria-label="보내기"]');
		expect(send).not.toBeNull();
		await act(async () => propsOf(send)?.onClick?.({ preventDefault: () => {} }));
		expect(JSON.stringify(sent())).toContain("first line");
	});

	it("a Korean composition's Enter never sends and never reaches the newline rule", async () => {
		await mount();
		await typeInto("한");
		const { prevented } = await press("Enter", { nativeEvent: { isComposing: true } });
		expect(prevented).toBe(false);
		expect(sent()).toEqual([]);
	});

	it("a physical keyboard's key makes Enter send like a desktop's", async () => {
		await mount();
		await typeInto("typed with a keyboard");
		await press("ArrowLeft");
		const { prevented } = await press("Enter");
		expect(prevented).toBe(true);
		expect(JSON.stringify(sent())).toContain("typed with a keyboard");
	});

	it("⌘↵ sends even before a physical key was seen", async () => {
		await mount();
		await typeInto("chord send");
		const { prevented } = await press("Enter", { metaKey: true });
		expect(prevented).toBe(true);
		expect(JSON.stringify(sent())).toContain("chord send");
	});

	it('the "Enter sends on mobile" setting makes a touch Enter send', async () => {
		useUiStore.setState({ displayPreferences: { mobileEnterSends: true } });
		await mount();
		await typeInto("send me");
		expect((propsOf(findTextarea()) as Record<string, unknown>).enterKeyHint).toBeUndefined();
		const { prevented } = await press("Enter");
		expect(prevented).toBe(true);
		expect(JSON.stringify(sent())).toContain("send me");
	});

	it("the desktop is unchanged: Enter sends, Shift+Enter adds a line, no return-key hint", async () => {
		input.current = null;
		await mount();
		await typeInto("desktop");
		expect((propsOf(findTextarea()) as Record<string, unknown>).enterKeyHint).toBeUndefined();
		expect((await press("Enter", { shiftKey: true })).prevented).toBe(false);
		expect(sent()).toEqual([]);
		expect((await press("Enter")).prevented).toBe(true);
		expect(JSON.stringify(sent())).toContain("desktop");
	});
});

describe("a tab whose omp is still starting", () => {
	it("takes typing and the Send button; the tab runtime holds the command until it is ready", async () => {
		input.current = null;
		await mount();
		await act(async () => useSessionStore.setState({ status: "starting" }));
		await typeInto("typed while starting");
		const send = document.querySelector('button[aria-label="Send"]');
		await act(async () => propsOf(send)?.onClick?.({ preventDefault: () => {} }));
		expect(JSON.stringify(sent())).toContain("typed while starting");
	});

	it("a tab waiting for another omp to let go of its session takes the message too, and sends it once it opens", async () => {
		input.current = null;
		await mount();
		await act(async () => useSessionStore.setState({ status: "error", sidecarHeld: true }));
		await typeInto("typed while held");
		const send = document.querySelector('button[aria-label="Send"]');
		expect(send?.getAttribute("disabled")).toBeNull();
		await act(async () => propsOf(send)?.onClick?.({ preventDefault: () => {} }));
		expect(JSON.stringify(sent())).toContain("typed while held");
	});

	it("a failed or exited tab still refuses with the connecting toast", async () => {
		input.current = null;
		await mount();
		await act(async () => useSessionStore.setState({ status: "error" }));
		await typeInto("typed while down");
		await press("Enter");
		expect(sent()).toEqual([]);
	});
});
