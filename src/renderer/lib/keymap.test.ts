/**
 * Contract tests for the GUI keybinding remap layer (B3 — plan/15 §3.5,
 * plan/17 §6.3): chord parse/serialize round-trips and alias acceptance,
 * replace-not-union compilation, both conflict classes (user-user error,
 * default-shadow warning), and override sanitization that ignores unknown
 * actions on hydration. B5 adds the single-chord-table invariants: every action
 * has exactly one reference group, every chord the app owns (registry default,
 * composer key, or native menu accelerator) has one claimant, and the reserved
 * chords actually block or warn in the recorder. GUI-local only — nothing here
 * touches the TUI's keybindings.yml.
 */

import { describe, expect, it } from "vitest";
import { NATIVE_CHORDS } from "../../shared/hotkeys";
import {
	actionKbd,
	actionShortcut,
	ariaKeyShortcut,
	chordFromEvent,
	compileKeymap,
	detectConflicts,
	formatChord,
	formatShortcut,
	KEYMAP_ACTIONS,
	keymapActionHeld,
	keymapActionsForGroup,
	parseChord,
	platformDefaults,
	RESERVED_CHORDS,
	reservedChords,
	reservedChordsForGroup,
	sanitizeOverrides,
	serializeChord,
} from "./keymap";

/** Canonical form of an input chord; throws when the chord does not parse. */
function canonical(input: string): string {
	const parsed = parseChord(input);
	if (!parsed) throw new Error(`"${input}" does not parse`);
	return serializeChord(parsed);
}

/** Electron accelerator spelling → the canonical chord the dialog promises.
 *  "CmdOrCtrl" is one chord: the dialog shows the ⌘ form for both platforms. */
function acceleratorToChord(accelerator: string): string {
	const parts = accelerator.split("+");
	const key = (parts.pop() ?? "").toUpperCase();
	const flags = { ctrl: false, alt: false, shift: false, meta: false };
	for (const part of parts) {
		const token = part.toLowerCase();
		if (token === "ctrl" || token === "control") flags.ctrl = true;
		else if (token === "alt" || token === "option") flags.alt = true;
		else if (token === "shift") flags.shift = true;
		else if (token === "cmd" || token === "command" || token === "cmdorctrl" || token === "commandorcontrol")
			flags.meta = true;
	}
	return serializeChord({ ...flags, key });
}

const NO_MODS = { ctrlKey: false, altKey: false, shiftKey: false, metaKey: false };

describe("parseChord/serializeChord", () => {
	it("round-trips every default chord in the action table", () => {
		for (const action of KEYMAP_ACTIONS) {
			for (const chord of action.defaults) {
				expect(canonical(chord), `${action.id} default "${chord}"`).toBe(chord);
			}
		}
	});

	it("accepts textual modifier aliases and normalizes order + case", () => {
		expect(canonical("ctrl+shift+p")).toBe("⇧⌃P");
		expect(canonical("Control-Shift-P")).toBe("⇧⌃P");
		expect(canonical("shift+ctrl+P")).toBe("⇧⌃P");
		expect(canonical("alt+r")).toBe("⌥R");
		expect(canonical("option+r")).toBe("⌥R");
		expect(canonical("alt+shift+p")).toBe("⌥⇧P");
		expect(canonical("cmd+k")).toBe("⌘K");
		expect(canonical("command+k")).toBe("⌘K");
		expect(canonical("meta+k")).toBe("⌘K");
		expect(canonical("super+k")).toBe("⌘K");
		expect(canonical("ctrl+alt+shift+meta+o")).toBe("⌥⇧⌃⌘O");
	});

	it("parses arrow, punctuation, and bare-plus/minus base keys", () => {
		expect(canonical("alt+up")).toBe("⌥↑");
		expect(canonical("ctrl+arrowup")).toBe("⌃↑");
		expect(canonical("cmd+,")).toBe("⌘,");
		expect(canonical("cmd+/")).toBe("⌘/");
		expect(canonical("ctrl+-")).toBe("⌃-");
		expect(canonical("ctrl++")).toBe("⌃+");
	});

	it("rejects chords without a real modifier or a base key", () => {
		expect(parseChord("p")).toBeNull();
		expect(parseChord("P")).toBeNull();
		expect(parseChord("shift+p")).toBeNull();
		expect(parseChord("⇧P")).toBeNull();
		expect(parseChord("")).toBeNull();
		expect(parseChord("ctrl+")).toBeNull();
		expect(parseChord("ctrl+shift")).toBeNull();
	});

	it("is stable through a second parse/serialize round-trip", () => {
		expect(canonical(canonical("Control-Shift-P"))).toBe("⇧⌃P");
		expect(canonical(canonical("alt+up"))).toBe("⌥↑");
	});
});

describe("chordFromEvent", () => {
	it("serializes keydown events to canonical chords", () => {
		expect(chordFromEvent({ key: "p", code: "KeyP", ...NO_MODS, ctrlKey: true })).toBe("⌃P");
		expect(chordFromEvent({ key: "P", code: "KeyP", ...NO_MODS, ctrlKey: true, shiftKey: true })).toBe("⇧⌃P");
		expect(chordFromEvent({ key: "ArrowUp", code: "ArrowUp", ...NO_MODS, altKey: true })).toBe("⌥↑");
		expect(chordFromEvent({ key: ",", code: "Comma", ...NO_MODS, metaKey: true })).toBe("⌘,");
		expect(chordFromEvent({ key: "/", code: "Slash", ...NO_MODS, metaKey: true })).toBe("⌘/");
	});

	it("prefers the physical code over ⌥-composed event.key characters", () => {
		// macOS reports ⌥R as key "®" — the pre-B3 hardcoded chains were code-based
		// for exactly this reason.
		expect(chordFromEvent({ key: "®", code: "KeyR", ...NO_MODS, altKey: true })).toBe("⌥R");
		expect(chordFromEvent({ key: "∏", code: "KeyP", ...NO_MODS, altKey: true, shiftKey: true })).toBe("⌥⇧P");
	});

	it("never forms chords from bare, shift-only, or pure-modifier keys", () => {
		expect(chordFromEvent({ key: "p", code: "KeyP", ...NO_MODS })).toBeNull();
		expect(chordFromEvent({ key: "P", code: "KeyP", ...NO_MODS, shiftKey: true })).toBeNull();
		expect(chordFromEvent({ key: "Control", code: "ControlLeft", ...NO_MODS, ctrlKey: true })).toBeNull();
	});

	it("leaves Shift+Tab to the browser: no chord, so focus navigation reaches the composer too", () => {
		expect(chordFromEvent({ key: "Tab", code: "Tab", ...NO_MODS, shiftKey: true })).toBeNull();
	});

	it("cycles the thinking level on ⌥⇧T on both platforms, where the ⌥-composed key is a symbol", () => {
		expect(chordFromEvent({ key: "ˇ", code: "KeyT", ...NO_MODS, altKey: true, shiftKey: true })).toBe("⌥⇧T");
		for (const platform of ["mac", "windows"] as const) {
			const map = compileKeymap(KEYMAP_ACTIONS, {}, platform);
			expect(map.get("⌥⇧T"), platform).toBe("thinking.cycle");
			// Beside, not instead of: the show/hide chord and the tab chords stay where they were.
			expect(map.get(platform === "mac" ? "⌃T" : "⌥⌃T"), platform).toBe("thinking.toggle");
		}
		expect(actionShortcut("thinking.cycle", "windows")).toBe("Alt+Shift+T");
		expect(actionShortcut("thinking.cycle", "mac")).toBe("⌥⇧T");
	});
});

describe("compileKeymap", () => {
	it("maps every default chord to its action when there are no overrides", () => {
		const map = compileKeymap(KEYMAP_ACTIONS, {});
		expect(map.get("⌃O")).toBe("tools.expand");
		expect(map.get("⇧⌃P")).toBe("model.cycleBackward");
		expect(map.get("⌥↑")).toBe("dequeue");
		expect(map.get("⌘K")).toBe("palette");
		expect(map.get("⌃K")).toBe("palette");
	});

	it("replaces an action's defaults with its override — never a union", () => {
		const map = compileKeymap(KEYMAP_ACTIONS, { "tools.expand": ["ctrl+shift+o"] });
		expect(map.get("⇧⌃O")).toBe("tools.expand");
		// The old default chord is dead…
		expect(map.has("⌃O")).toBe(false);
		// …while untouched actions keep their defaults.
		expect(map.get("⌃T")).toBe("thinking.toggle");
	});

	it("lets an explicit user chord win a shadowed default slot", () => {
		const map = compileKeymap(KEYMAP_ACTIONS, { retry: ["ctrl+o"] });
		expect(map.get("⌃O")).toBe("retry");
	});
});

describe("detectConflicts", () => {
	it("flags one chord claimed by two user bindings as an error", () => {
		const conflicts = detectConflicts(KEYMAP_ACTIONS, { retry: ["⌃⇧R"], dequeue: ["ctrl+shift+r"] });
		expect(conflicts).toEqual([{ kind: "error", chord: "⇧⌃R", actionIds: ["retry", "dequeue"] }]);
	});

	it("warns when a user chord shadows another action's live default", () => {
		const conflicts = detectConflicts(KEYMAP_ACTIONS, { retry: ["⌃O"] });
		expect(conflicts).toEqual([{ kind: "warning", chord: "⌃O", actionIds: ["retry", "tools.expand"] }]);
	});

	it("drops the shadow warning once the shadowed action is itself remapped", () => {
		const conflicts = detectConflicts(KEYMAP_ACTIONS, { retry: ["⌃O"], "tools.expand": ["ctrl+shift+o"] });
		expect(conflicts).toEqual([]);
	});

	it("ignores a user chord equal to its own action's default or listed twice", () => {
		expect(detectConflicts(KEYMAP_ACTIONS, { retry: ["⌥R"] })).toEqual([]);
		expect(detectConflicts(KEYMAP_ACTIONS, { retry: ["⌃⇧R", "ctrl+shift+r"] })).toEqual([]);
	});

	it("blocks a binding on a chord the native layer already registers", () => {
		// Electron resolves the menu/global accelerator before the renderer sees
		// the keydown, so such a binding could never fire.
		expect(detectConflicts(KEYMAP_ACTIONS, { retry: ["⌘N"] })).toEqual([
			{ kind: "error", chord: "⌘N", actionIds: ["retry", "session.new"] },
		]);
	});

	it("warns for a composer chord instead: it still fires anywhere else", () => {
		expect(detectConflicts(KEYMAP_ACTIONS, { retry: ["⌃R"] })).toEqual([
			{ kind: "warning", chord: "⌃R", actionIds: ["retry", "composer.history"] },
		]);
	});
});

describe("hotkey reference table", () => {
	it("files every remappable action in exactly one group", () => {
		// A second group would render the action twice (two rows, one binding); a
		// dropped one could never be remapped at all — Settings › Keyboard is the
		// only entry point. The required `hotkeyGroup` field makes "none" a type
		// error, and KeyboardSection's render test covers "no section for this group".
		const seen = new Set<string>();
		for (const group of new Set(KEYMAP_ACTIONS.map(action => action.hotkeyGroup))) {
			for (const action of keymapActionsForGroup(group)) {
				expect(seen.has(action.id), `${action.id} claimed by two groups`).toBe(false);
				seen.add(action.id);
			}
		}
		expect([...seen].sort()).toEqual(KEYMAP_ACTIONS.map(action => action.id).sort());
	});

	it("gives every chord the app owns exactly one claimant", () => {
		// Two owners of one chord is a dead binding: the compiled map lets the
		// later action win, and a default landing on the composer's ⌃R or a menu
		// accelerator never reaches the renderer at all.
		const claims = [
			...KEYMAP_ACTIONS.flatMap(action => action.defaults.map(chord => ({ id: action.id, chord }))),
			...RESERVED_CHORDS.map(entry => ({ id: entry.id, chord: entry.chord })),
		];
		for (const claim of claims) expect(canonical(claim.chord), `"${claim.chord}"`).toBe(claim.chord);
		const chords = claims.map(claim => claim.chord);
		expect(new Set(chords).size).toBe(chords.length);
	});

	it("lists each native menu chord once, in both owners' tables", () => {
		const native = reservedChordsForGroup("native").map(entry => entry.id);
		expect(native.sort()).toEqual(NATIVE_CHORDS.map(entry => entry.id).sort());
	});

	it("spells every Electron accelerator with the keys the dialog displays", () => {
		// The menu registers the accelerator; the dialog promises the chord. Edit
		// only one of the two and the documented shortcut does nothing.
		for (const entry of NATIVE_CHORDS) {
			expect(acceleratorToChord(entry.accelerator), entry.id).toBe(entry.chord);
		}
	});
});

describe("platform defaults", () => {
	it("keeps every macOS default exactly as the action table spells it", () => {
		for (const action of KEYMAP_ACTIONS) {
			expect(platformDefaults(action, "mac"), action.id).toBe(action.defaults);
		}
		expect(reservedChords("mac")).toBe(RESERVED_CHORDS);
		const map = compileKeymap(KEYMAP_ACTIONS, {}, "mac");
		expect(map.get("⌘T")).toBe("tab.new");
		expect(map.get("⇧⌘T")).toBe("tab.newChat");
		expect(map.get("⌘W")).toBe("tab.close");
		expect(map.get("⌃T")).toBe("thinking.toggle");
	});

	it("compiles Windows defaults without ⌘ (the Win key) and with one claimant per chord", () => {
		// ⌘ is OS-reserved on Windows; a duplicate is a dead binding, and one
		// landing on a CmdOrCtrl menu accelerator never reaches the renderer.
		const claims = [
			...KEYMAP_ACTIONS.flatMap(action =>
				platformDefaults(action, "windows").map(chord => ({ id: action.id, chord })),
			),
			...reservedChords("windows").map(entry => ({ id: entry.id, chord: entry.chord })),
		];
		for (const claim of claims) {
			expect(canonical(claim.chord), `${claim.id} "${claim.chord}"`).toBe(claim.chord);
			expect(claim.chord, claim.id).not.toContain("⌘");
		}
		const chords = claims.map(claim => claim.chord);
		expect(new Set(chords).size).toBe(chords.length);
	});

	it("binds the tab chords to Ctrl on Windows and moves thinking.toggle off ⌃T", () => {
		const map = compileKeymap(KEYMAP_ACTIONS, {}, "windows");
		expect(map.get("⌃T")).toBe("tab.new");
		expect(map.get("⇧⌃T")).toBe("tab.newChat");
		expect(map.get("⌃W")).toBe("tab.close");
		expect(map.get("⌥⌃T")).toBe("thinking.toggle");
		expect(map.get("⌃K")).toBe("palette");
		expect([...map.keys()].filter(chord => chord.includes("⌘"))).toEqual([]);
		expect(chordFromEvent({ key: "t", code: "KeyT", ...NO_MODS, ctrlKey: true })).toBe("⌃T");
	});

	it("conflict-checks against the Windows reading of the native chords", () => {
		expect(detectConflicts(KEYMAP_ACTIONS, { retry: ["⌃N"] }, "windows")).toEqual([
			{ kind: "error", chord: "⌃N", actionIds: ["retry", "session.new"] },
		]);
		expect(detectConflicts(KEYMAP_ACTIONS, { retry: ["⌃T"] }, "windows")).toEqual([
			{ kind: "warning", chord: "⌃T", actionIds: ["retry", "tab.new"] },
		]);
		expect(reservedChordsForGroup("native", "windows").map(entry => entry.chord)).toEqual([
			"⇧⌃O",
			"⌃N",
			"⌃E",
			"⇧⌃N",
			"⇧⌃W",
		]);
	});
});

describe("shortcut labels", () => {
	it("spells chords with glyphs on macOS and Ctrl/Alt/Shift on Windows", () => {
		expect(formatChord("⇧⌘T", "mac")).toBe("⇧⌘T");
		expect(formatChord("⇧⌃T", "windows")).toBe("Ctrl+Shift+T");
		expect(formatChord("⌥⌃T", "windows")).toBe("Ctrl+Alt+T");
		expect(formatChord("⌥T", "windows")).toBe("Alt+T");
		expect(formatChord("⌃↵", "windows")).toBe("Ctrl+Enter");
		expect(formatChord("⇧Tab", "windows")).toBe("Shift+Tab");
		// A user override is an explicit chord: ⌘ stays the Win key.
		expect(formatChord("⌘J", "windows")).toBe("Win+J");
	});

	it("reads ⌘ in macOS-spelled labels as CmdOrCtrl on Windows", () => {
		expect(formatShortcut("⇧⌘T", "windows")).toBe("Ctrl+Shift+T");
		expect(formatShortcut("⌘↵", "windows")).toBe("Ctrl+Enter");
		expect(formatShortcut("⌘K / ⌃K", "windows")).toBe("Ctrl+K");
		expect(formatShortcut("-> / =>", "windows")).toBe("-> / =>");
		expect(formatShortcut("⇧⌘T", "mac")).toBe("⇧⌘T");
		expect(actionShortcut("tab.newChat", "windows")).toBe("Ctrl+Shift+T");
		expect(actionShortcut("thinking.toggle", "windows")).toBe("Ctrl+Alt+T");
		expect(actionShortcut("tab.newChat", "mac")).toBe("⇧⌘T");
	});

	it("names a shortcut for aria-keyshortcuts as it fires on each platform", () => {
		expect(ariaKeyShortcut("⌥A", "mac")).toBe("Alt+A");
		expect(ariaKeyShortcut("⇧⌘T", "mac")).toBe("Shift+Meta+T");
		expect(ariaKeyShortcut("⇧⌘T", "windows")).toBe("Control+Shift+T");
		expect(ariaKeyShortcut("⌥↑", "mac")).toBe("Alt+ArrowUp");
		expect(ariaKeyShortcut("⌘⎋", "mac")).toBe("Meta+Escape");
		expect(ariaKeyShortcut("not a chord", "mac")).toBeUndefined();
	});

	it("hands Kbd the chord an action fires on this platform, then the user's override", () => {
		// quickOpen is ⌘P on macOS but ⌥⌃P on Windows (⌃P belongs to model cycling there).
		expect(formatShortcut(actionKbd("quickOpen", undefined, "mac"), "mac")).toBe("⌘P");
		expect(formatShortcut(actionKbd("quickOpen", undefined, "windows"), "windows")).toBe("Ctrl+Alt+P");
		expect(formatShortcut(actionKbd("palette", undefined, "windows"), "windows")).toBe("Ctrl+K");
		expect(actionKbd("quickOpen", { quickOpen: ["⌥⌘F9"] }, "windows")).toBe("⌥⌘F9");
	});
});

describe("workbench navigation chords", () => {
	it("jumps to tab 1–8 with ⌘1…⌘8 and to the last tab with ⌘9", () => {
		const mac = compileKeymap(KEYMAP_ACTIONS, {}, "mac");
		for (let n = 1; n <= 8; n++) expect(mac.get(`⌘${n}`)).toBe(`tab.goto${n}`);
		expect(mac.get("⌘9")).toBe("tab.gotoLast");
		const windows = compileKeymap(KEYMAP_ACTIONS, {}, "windows");
		expect(windows.get("⌃1")).toBe("tab.goto1");
		expect(windows.get("⌃9")).toBe("tab.gotoLast");
		expect(chordFromEvent({ key: "3", code: "Digit3", ...NO_MODS, metaKey: true })).toBe("⌘3");
	});

	it("cycles tabs with ⇧⌘[ / ⇧⌘] and ⌘PageUp / ⌘PageDown; ⌃Tab is the most-recent switcher", () => {
		const mac = compileKeymap(KEYMAP_ACTIONS, {}, "mac");
		expect(mac.get("⇧⌘]")).toBe("tab.next");
		expect(mac.get("⇧⌘[")).toBe("tab.prev");
		expect(mac.get("⌘⇟")).toBe("tab.next");
		expect(mac.get("⌘⇞")).toBe("tab.prev");
		expect(mac.get("⌃⇥")).toBe("tab.switcher");
		expect(mac.get("⇧⌃⇥")).toBe("tab.switcherBack");
		expect(mac.get("⇧⌘A")).toBe("tab.overview");
		expect(mac.get("⌘[")).toBe("nav.back");
		expect(mac.get("⌥⌘↓")).toBe("pane.focusDown");
		expect(chordFromEvent({ key: "PageDown", code: "PageDown", ...NO_MODS, metaKey: true })).toBe("⌘⇟");
		expect(chordFromEvent({ key: "}", code: "BracketRight", ...NO_MODS, metaKey: true, shiftKey: true })).toBe("⇧⌘]");
		expect(canonical("ctrl+pageup")).toBe("⌃⇞");
		expect(formatChord("⌃⇟", "windows")).toBe("Ctrl+PageDown");
		const windows = compileKeymap(KEYMAP_ACTIONS, {}, "windows");
		expect(windows.get("⇧⌃]")).toBe("tab.next");
		expect(windows.get("⌃⇞")).toBe("tab.prev");
	});

	it("opens quick open, session search, reopen and the palette on the workbench chords", () => {
		const mac = compileKeymap(KEYMAP_ACTIONS, {}, "mac");
		expect(mac.get("⌘P")).toBe("quickOpen");
		expect(mac.get("⇧⌘F")).toBe("sessions.search");
		expect(mac.get("⌥⌘T")).toBe("tab.reopen");
		expect(mac.get("⇧⌘P")).toBe("palette");
		expect(mac.get("⌃P")).toBe("model.cycleForward");
		// Windows: ⌃P / ⇧⌃P stay model cycling (TUI parity), ⌥⌃T stays thinking.toggle.
		const windows = compileKeymap(KEYMAP_ACTIONS, {}, "windows");
		expect(windows.get("⌃P")).toBe("model.cycleForward");
		expect(windows.get("⇧⌃P")).toBe("model.cycleBackward");
		expect(windows.get("⌥⌃P")).toBe("quickOpen");
		expect(windows.get("⇧⌃F")).toBe("sessions.search");
		expect(windows.get("⌥⇧⌃T")).toBe("tab.reopen");
		expect(windows.get("⌥⌃T")).toBe("thinking.toggle");
	});

	it("keeps ⌘J (Windows Ctrl+J) on the side panel toggle beside the newer workbench chords", () => {
		// e2e opens the panel with ControlOrMeta+J; on macOS ⌃J stays the composer's newline.
		const mac = compileKeymap(KEYMAP_ACTIONS, {}, "mac");
		expect(mac.get("⌘J")).toBe("panel.toggle");
		expect(mac.get("⌃J")).toBeUndefined();
		expect(compileKeymap(KEYMAP_ACTIONS, {}, "windows").get("⌃J")).toBe("panel.toggle");
	});
});

describe("sanitizeOverrides", () => {
	it("drops unknown actions, non-arrays, unparsable and duplicate chords", () => {
		const raw = {
			"bogus.action": ["ctrl+q"],
			retry: ["alt+shift+r", "⌥⇧R", "not a chord", 42],
			"tools.expand": "ctrl+o",
			dequeue: [],
		};
		expect(sanitizeOverrides(KEYMAP_ACTIONS, raw)).toEqual({ retry: ["⌥⇧R"] });
	});

	it("returns an empty table for non-object payloads", () => {
		expect(sanitizeOverrides(KEYMAP_ACTIONS, null)).toEqual({});
		expect(sanitizeOverrides(KEYMAP_ACTIONS, ["ctrl+o"])).toEqual({});
		expect(sanitizeOverrides(KEYMAP_ACTIONS, "ctrl+o")).toEqual({});
	});
});

describe("keymapActionHeld", () => {
	const held = (destination: string, overlayOpen = false) =>
		KEYMAP_ACTIONS.filter(action => keymapActionHeld(action, { destination, overlayOpen })).map(action => action.id);
	const unsafe = KEYMAP_ACTIONS.filter(action => !action.overlaySafe).map(action => action.id);

	it("holds nothing on a session, and all but the overlay-safe actions under an overlay or on a page", () => {
		expect(held("session")).toEqual([]);
		expect(held("settings")).toEqual(unsafe);
		for (const destination of ["session", "tab"]) expect(held(destination, true)).toEqual(unsafe);
	});

	it("leaves every tab chord working on a group's or a bot's tab, and never reaches the session under it (#1019)", () => {
		const onTab = held("tab");
		expect(onTab.filter(id => /^(?:tab|nav)\./.test(id))).toEqual([]);
		expect(onTab).toEqual(
			expect.arrayContaining(["retry", "dequeue", "thinking.cycle", "model.cycleBackward", "find", "pane.next"]),
		);
	});
});
