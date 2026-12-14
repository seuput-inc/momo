import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { readSidebarPrefs, type SidebarChange, sidebarPatch } from "./sidebar-prefs";

/** The rows the core's owner of the blob is held to (`crates/agent/src/prefs/sidebar.rs`), captured from these. */
interface Captured {
	now: number;
	states: unknown[];
	payloads: unknown[];
	reads: { state: number; read: unknown }[];
	updates: { state: number; payload: number; written?: unknown; error?: string }[];
}

const table: Captured = JSON.parse(
	readFileSync(join(__dirname, "../../native/momo/crates/agent/src/prefs/sidebar-captured.json"), "utf8"),
);
/** `undefined` was captured as `{"absent": true}`. */
const given = (value: unknown) => (JSON.stringify(value) === JSON.stringify({ absent: true }) ? undefined : value);

describe("the page's sidebar rules", () => {
	it("read every captured blob as the core reads it", () => {
		for (const row of table.reads) expect(readSidebarPrefs(given(table.states[row.state]))).toEqual(row.read);
	});

	it("leave every blob the core stores for each change it takes", () => {
		const taken = table.updates.filter(row => row.error === undefined);
		expect(taken.length).toBeGreaterThan(400);
		for (const row of taken) {
			const state = readSidebarPrefs(given(table.states[row.state]));
			const patch = sidebarPatch(state, table.payloads[row.payload] as SidebarChange, table.now);
			const written = Object.keys(patch).length ? { ...state, ...patch } : null;
			expect(JSON.stringify(written), `state ${row.state} payload ${row.payload}`).toBe(JSON.stringify(row.written));
		}
	});
});

describe("legacy sidebar preferences", () => {
	it("ignores old mute lists and keeps the project's pin", () => {
		const prefs = readSidebarPrefs({
			mutedGroups: ["/a", 3, ""],
			mutedSessions: ["/s/1.jsonl"],
			pinnedGroups: ["/p"],
		});
		expect(prefs).toEqual(readSidebarPrefs({ pinnedGroups: ["/p"] }));
	});
});

describe("keyed entries: project groups, colors, emoji and a session's parent", () => {
	it("sets, trims and removes an entry, and keeps a parent's empty 'no parent'", () => {
		let state = readSidebarPrefs({});
		const apply = (change: SidebarChange) => {
			const patch = sidebarPatch(state, change);
			state = { ...state, ...patch };
			return patch;
		};
		expect(apply({ op: "set-entry", field: "projectGroups", key: "/a", value: "  Clients " })).toEqual({
			projectGroups: { "/a": "Clients" },
		});
		expect(apply({ op: "set-entry", field: "projectGroups", key: "/a", value: "Clients" })).toEqual({});
		expect(apply({ op: "set-entry", field: "projectGroups", key: "/a", value: " " })).toEqual({ projectGroups: {} });
		expect(apply({ op: "set-entry", field: "sessionParents", key: "/s/2", value: "" })).toEqual({
			sessionParents: { "/s/2": "" },
		});
		expect(apply({ op: "set-entry", field: "sessionParents", key: "/s/2", value: null })).toEqual({
			sessionParents: {},
		});
	});

	it("renames a group for every project in it, or takes them all out of it", () => {
		const state = readSidebarPrefs({ projectGroups: { "/a": "Clients", "/b": "Tools", "/c": "Clients" } });
		expect(sidebarPatch(state, { op: "rename-project-group", from: "Clients", to: "Customers" })).toEqual({
			projectGroups: { "/a": "Customers", "/b": "Tools", "/c": "Customers" },
		});
		expect(sidebarPatch(state, { op: "rename-project-group", from: "Clients", to: null })).toEqual({
			projectGroups: { "/b": "Tools" },
		});
		expect(sidebarPatch(state, { op: "rename-project-group", from: "Nobody", to: "X" })).toEqual({});
	});
});
