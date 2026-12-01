import { describe, expect, it } from "vitest";
import { KEYMAP_FILE_VERSION, keymapFileText, readKeymapFile } from "./keymap-file";

const file = (keybindings: Record<string, unknown>, extra: Record<string, unknown> = {}) =>
	JSON.stringify({ version: KEYMAP_FILE_VERSION, keybindings, ...extra });

describe("keymap file", () => {
	it("goes round: a saved keymap reads back as the same table with nothing to change", () => {
		const overrides = { retry: ["⌥⌃R"], "pr.center": ["⌥⇧P", "⌥⌃P"] };
		const read = readKeymapFile(keymapFileText(overrides), overrides, "mac");
		expect(read).toEqual({ ok: true, table: overrides, changes: [], diagnostics: [] });
	});

	it("reads aliased spellings and lists what changes, an action left out going back to its default", () => {
		const read = readKeymapFile(file({ retry: ["ctrl+alt+r"] }), { "pr.center": ["⌥⇧P"] }, "mac");
		expect(read).toMatchObject({
			ok: true,
			table: { retry: ["⌥⌃R"] },
			changes: [
				{ actionId: "retry", from: null, to: ["⌥⌃R"] },
				{ actionId: "pr.center", from: ["⌥⇧P"], to: null },
			],
		});
	});

	it("names an unknown action, a key it does not know, a bad list and a chord with no modifier, and drops them", () => {
		const read = readKeymapFile(
			file({ "no.such": ["⌥X"], retry: "⌥R", "pr.center": ["P", "⌥⌃P"] }, { platforms: {} }),
			{},
			"mac",
		);
		if (!read.ok) throw new Error(read.reason);
		expect(read.table).toEqual({ "pr.center": ["⌥⌃P"] });
		expect(read.diagnostics).toEqual([
			{ severity: "warning", code: "unknownKey", key: "platforms" },
			{ severity: "warning", code: "unknownAction", actionId: "no.such" },
			{ severity: "error", code: "notList", actionId: "retry" },
			{ severity: "error", code: "invalidChord", actionId: "pr.center", chord: "P" },
		]);
	});

	it("gives no action a chord two claim or the native menu owns, and warns of a shadowed default", () => {
		const read = readKeymapFile(file({ retry: ["⌥⌃K", "⌘N"], "pr.center": ["⌥⌃K"], dequeue: ["⌃O"] }), {}, "mac");
		if (!read.ok) throw new Error(read.reason);
		// ⌥⌃K is claimed twice and ⌘N is the menu's New session: neither binds; ⌃O (Expand tools) only warns.
		expect(read.table).toEqual({ dequeue: ["⌃O"] });
		expect(read.diagnostics).toEqual(
			expect.arrayContaining([
				{ severity: "error", code: "conflict", chord: "⌥⌃K", actionIds: ["retry", "pr.center"] },
				{ severity: "error", code: "conflict", chord: "⌘N", actionIds: ["retry", "session.new"] },
				{ severity: "warning", code: "shadow", chord: "⌃O", actionIds: ["dequeue", "tools.expand"] },
			]),
		);
	});

	it("refuses what is not a keymap file", () => {
		expect(readKeymapFile("{", {}, "mac")).toEqual({ ok: false, reason: "invalidJson" });
		expect(readKeymapFile("[]", {}, "mac")).toEqual({ ok: false, reason: "notKeymap" });
		expect(readKeymapFile(JSON.stringify({ version: 9, keybindings: {} }), {}, "mac")).toEqual({
			ok: false,
			reason: "newerVersion",
		});
	});
});
