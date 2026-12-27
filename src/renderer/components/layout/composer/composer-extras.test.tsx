import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { translate } from "../../../lib/i18n";
import { composerExtras, preloadComposerExtras } from "./composer-extras";
import type * as Views from "./composer-menu-views";
import { cleanup, findTextarea, mount, press, typeInto } from "./InputArea.test-harness";

const { pending, requestViews } = vi.hoisted(() => ({
	pending: Promise.withResolvers<void>(),
	requestViews: vi.fn(),
}));
vi.mock("./composer-menu-views", async original => {
	requestViews();
	await pending.promise;
	return original<typeof Views>();
});

afterEach(async () => {
	pending.resolve();
	await cleanup();
});

it("warms only the helpers on idle and keeps the first keyboard selection while menu views load", async () => {
	const { prompt } = await mount();
	const field = findTextarea();
	const status = document.querySelector("[data-completion-status]");
	expect(status).not.toBeNull();
	expect(composerExtras()).toBeUndefined();
	await preloadComposerExtras();
	expect(composerExtras()?.mentionSessions).toBeTypeOf("function");
	expect(composerExtras()?.withPastedLinks).toBeTypeOf("function");
	expect(requestViews).not.toHaveBeenCalled();

	field.setSelectionRange(3, 3);
	await typeInto("#12");
	expect(document.querySelector('[role="option"]')).toBeNull();
	expect(status?.textContent).toBe(translate("input.menu.count", { count: 2 }));
	expect((await press("ArrowDown")).prevented).toBe(true);

	await act(async () => {
		pending.resolve();
		await vi.dynamicImportSettled();
	});
	expect(requestViews).toHaveBeenCalledTimes(1);
	expect(findTextarea()).toBe(field);
	const selected = document.querySelector('[role="option"][aria-selected="true"]');
	expect(selected?.id).toBe(field.getAttribute("aria-activedescendant"));
	expect(selected?.textContent).toContain("issue://12");
	await press("Enter");
	expect(field.value).toBe("issue://12 ");
	expect(prompt).not.toHaveBeenCalled();
});
