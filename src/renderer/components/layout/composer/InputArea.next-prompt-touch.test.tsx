import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { NextPromptState } from "../../../../../resources/gui-bridge/modes/next-prompt-contracts";
import type * as ShellMode from "../../../hooks/use-shell-mode";
import { translate } from "../../../lib/i18n";
import { useComposerStore } from "../../../stores/composer";
import { useNextPromptStore } from "../../../stores/next-prompt";
import { useSessionStore } from "../../../stores/session";
import {
	cleanup,
	findTextarea,
	mount as mountInputArea,
	placeholder,
	propsOf,
	typeInto,
} from "./InputArea.test-harness";

/** The input and the shell mode the shell reports; the other next-prompt tests run with no web shell (mouse). */
const input = vi.hoisted(() => ({ current: "touch" as "touch" | null, mode: null as "phone" | null }));
vi.mock("../../../hooks/use-shell-mode", async importOriginal => ({
	...(await importOriginal<typeof ShellMode>()),
	useShellInput: () => input.current,
	useShellMode: () => input.mode,
}));

const BUILTIN: NextPromptState = {
	suggestions: true,
	inline: true,
	legacyExtension: false,
	requests: { suggest: 0, inline: 0 },
};

/** The chips a person can see: the row keeps its place while typing (`data-away`), its chips hidden. */
const chipButtons = () => Array.from(document.querySelectorAll(".omp-next-chips:not([data-away]) [data-next-chip]"));

async function fire(name: string, element: unknown, event: Record<string, unknown> = {}): Promise<void> {
	await act(async () => propsOf(element)[name]?.({ preventDefault: () => {}, ...event }));
}

async function advance(ms: number): Promise<void> {
	await act(async () => {
		await vi.advanceTimersByTimeAsync(ms);
	});
}

async function suggest(...candidates: string[]): Promise<void> {
	await act(async () =>
		useNextPromptStore.getState().recordUpdate("s1", {
			type: "next_prompt_update",
			status: "ready",
			sessionId: "s1",
			candidates,
		}),
	);
}

async function mount() {
	const spies = await mountInputArea({ inlineCompletion: " into smaller functions" });
	await act(async () => useSessionStore.setState({ nextPrompt: BUILTIN }));
	return spies;
}

beforeEach(() => {
	input.current = "touch";
	input.mode = null;
});

afterEach(async () => {
	vi.useRealTimers();
	await cleanup();
});

describe("InputArea prompt suggestions on touch", () => {
	it("shows the best candidate as the placeholder, and no key hints", async () => {
		await mount();
		await suggest("best one", "second option", "third option");
		expect(placeholder()).toBe("best one");
		const buttons = chipButtons();
		expect(buttons.map(button => button.textContent)).toEqual(["second option", "third option"]);
		for (const button of buttons) {
			expect(button.querySelector("kbd")).toBeNull();
			expect(button.getAttribute("aria-keyshortcuts")).toBeNull();
		}
		// The Tab / ⌥1 hint over the field and a Kbd anywhere in the suggestion row are desktop-only.
		expect(document.querySelector(".omp-next-chips kbd")).toBeNull();
		expect(document.body.textContent).not.toContain(translate("input.suggestion.accept"));
		expect(document.querySelector(".omp-next-chips")?.getAttribute("data-touch")).toBe("true");
	});

	it("a tap fills the composer with the text and sends nothing", async () => {
		const { prompt, rpcCommand } = await mount();
		await suggest("best one", "second option");
		await fire("onClick", chipButtons()[0]);
		expect(useComposerStore.getState().draft).toBe("second option");
		expect(prompt).not.toHaveBeenCalled();
		expect(rpcCommand.mock.calls.some(([command]) => command.type === "prompt")).toBe(false);
		expect(chipButtons()).toHaveLength(0);
	});

	it("a long press leaves only the original chips and sends nothing", async () => {
		const { prompt } = await mount();
		await suggest("best one", "second option");
		await fire("onContextMenu", chipButtons()[0]);
		expect(document.querySelectorAll(".omp-next-chips button")).toHaveLength(1);
		expect(useComposerStore.getState().draft).toBe("");
		expect(prompt).not.toHaveBeenCalled();
	});

	it("hides the row while typing and with no suggestions", async () => {
		await mount();
		expect(document.querySelector(".omp-next-chips:not([data-away])")).toBeNull();
		await suggest("only best");
		expect(document.querySelector(".omp-next-chips")).toBeNull();
		await fire("onClick", document.querySelector("[data-next-accept]"));
		expect(useComposerStore.getState().draft).toBe("only best");
		await typeInto("a");
		expect(chipButtons()).toHaveLength(0);
	});

	it("on a phone the chips are one row of their own above the box (no status row), and typing hides them", async () => {
		input.mode = "phone";
		const { prompt } = await mount();
		await suggest("best one", "second option");
		expect(document.querySelector("[data-status-row]")).toBeNull();
		expect(document.querySelector(".omp-composer-box .omp-next-chips")).toBeNull();
		expect(document.querySelector(".omp-next-chips")).not.toBeNull();
		expect(chipButtons().map(button => button.textContent)).toEqual(["second option"]);
		await typeInto("a");
		expect(chipButtons()).toHaveLength(0);
		// Tapping a chip still fills the field and sends nothing.
		await typeInto("");
		await fire("onClick", chipButtons()[0]);
		expect(useComposerStore.getState().draft).toBe("second option");
		expect(prompt).not.toHaveBeenCalled();
	});

	it("makes no inline completion request: the keyboard's own suggestions and the IME own the draft", async () => {
		const { rpcCommand, completeInline } = await mount();
		vi.useFakeTimers();
		await fire("onFocus", findTextarea());
		await typeInto("please refactor the parser");
		await advance(5000);
		expect(completeInline).not.toHaveBeenCalled();
		expect(rpcCommand.mock.calls.filter(([command]) => command.type === "complete_inline")).toHaveLength(0);
		expect(document.querySelector("[data-inline-ghost]")).toBeNull();
	});

	it("keeps the mouse layout: placeholder text, a Tab hint, ⌥N chips and inline requests", async () => {
		input.current = null;
		await mount();
		await suggest("best one", "second option");
		expect(placeholder()).toBe("best one");
		expect(chipButtons().map(button => button.textContent?.replace(/⌥\d$/, ""))).toEqual(["second option"]);
		expect(chipButtons()[0]?.getAttribute("aria-keyshortcuts")).toBe("Alt+2");
		expect(document.body.textContent).toContain(translate("input.suggestion.accept"));
		expect(document.querySelector(".omp-next-chips")?.getAttribute("data-touch")).toBeNull();
	});
});
