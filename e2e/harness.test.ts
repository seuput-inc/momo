import type { Locator, Page } from "@playwright/test";
import { expect, it, vi } from "vitest";
import { openSessionMode } from "./harness";

vi.mock("@playwright/test", () => ({ expect: () => ({ toBeVisible: vi.fn() }) }));

it.each([true, false])("counts every tap to open Autopilot with drawer=%s", async drawer => {
	const button = (visible: boolean) => ({
		first() {
			return this;
		},
		isVisible: async () => visible,
		click: vi.fn(),
	});
	const menu = button(true);
	const entry = button(!drawer);
	const command = button(true);
	const palette = {
		getByRole: () => ({ fill: vi.fn() }),
		locator: () => command,
	};
	const page = {
		getByRole: () => menu,
		locator: (selector: string) => (selector.includes("data-command-center-entry") ? entry : palette),
	} as unknown as Page;
	const tap = vi.fn(async (_target: Locator) => {});
	await openSessionMode(page, "autopilot", tap);
	expect(tap.mock.calls.map(([target]) => target)).toEqual(drawer ? [menu, entry, command] : [entry, command]);
});
