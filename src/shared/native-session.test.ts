import { describe, expect, it } from "vitest";
import { isNativeSessionId, isSessionRef } from "./native-session";

/** What a Direct API tab's `get_state.sessionFile` reports (`format_direct_resume_id`). */
const DIRECT_ID = "direct:3f1c2a9e-8b7d-4c6e-9a51-0d2e4f6b8c13";

describe("isNativeSessionId", () => {
	it("takes each backend's ids and refuses paths, reserved keys and a drive-relative path", () => {
		for (const id of [
			"6f1c2a9e-8b7d-4c6e-9a51-0d2e4f6b8c13",
			"thread_abc",
			DIRECT_ID,
			"momo-pending-0a1b",
			"conv.pb",
		])
			expect(isNativeSessionId(id), id).toBe(true);
		for (const id of [
			"C:relative",
			"c:x",
			"C:\\Users\\x",
			"../x",
			"/s/a",
			"tab:1",
			"momo-wsl:abc",
			" x",
			"a.jsonl",
			"",
		])
			expect(isNativeSessionId(id), id).toBe(false);
		// Real session files on either system stay session references.
		for (const file of ["/Users/x/.omp/agent/sessions/p/s.jsonl", "C:\\Users\\x\\s.jsonl"])
			expect(isSessionRef(file), file).toBe(true);
		expect(isSessionRef("C:relative")).toBe(false);
	});
});
