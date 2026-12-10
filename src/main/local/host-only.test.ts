/** Only main's own host starts or releases a chat's turn scope: the mark it sets never survives a copy across IPC. */
import { describe, expect, it } from "vitest";
import { HOST_ISSUED, hostIssued, hostOnlyCommandRefusal } from "./host-only";

describe("host-only commands", () => {
	it("reads both host-only refusals from the core and allows ordinary commands", () => {
		expect(hostOnlyCommandRefusal({ type: "agent_turn_scope" })).toMatch(/only by Momo itself/);
		expect(hostOnlyCommandRefusal({ type: "standing_sections_set" })).toMatch(/only by Momo itself/);
		expect(hostOnlyCommandRefusal({ type: "constructor" })).toBeUndefined();
		expect(hostOnlyCommandRefusal({ type: "prompt" })).toBeUndefined();
	});

	it("knows main's own dispatch by a mark a window's, a page's or a device's payload cannot carry", () => {
		const command = { type: "agent_turn_scope", action: "clear", token: "0123456789abcdef" };
		const own = { tabId: "t1", command, [HOST_ISSUED]: true };
		expect(hostIssued(own)).toBe(true);
		// What crosses IPC, a socket or a paired link is a structured or JSON copy: the symbol is gone.
		expect(hostIssued(structuredClone(own))).toBe(false);
		expect(hostIssued(JSON.parse(JSON.stringify(own)))).toBe(false);
		expect(hostIssued({ tabId: "t1", command, "Symbol(momo.host-issued)": true })).toBe(false);
	});
});
