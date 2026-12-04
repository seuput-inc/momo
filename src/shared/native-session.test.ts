import { describe, expect, it } from "vitest";
import type { IpcAgentBackendId } from "./ipc-types";
import { isCleanAbsoluteFolder, isNativeSessionId, isSessionRef, nativeCliResume } from "./native-session";

const DIRECT: IpcAgentBackendId = { kind: "direct_api", provider: "anthropic" };
const CODEX: IpcAgentBackendId = { kind: "provider_cli", provider: "codex" };
/** What a Direct API tab's `get_state.sessionFile` reports (`format_direct_resume_id`). */
const DIRECT_ID = "direct:3f1c2a9e-8b7d-4c6e-9a51-0d2e4f6b8c13";

const handle = (backend: IpcAgentBackendId, nativeId: string, cwd?: unknown) => ({
	backend,
	nativeId,
	...(cwd === undefined ? {} : { cwd }),
});

describe("nativeCliResume", () => {
	it("reopens a Direct API conversation by its real direct:<UUID> id", () => {
		expect(nativeCliResume(DIRECT, handle(DIRECT, DIRECT_ID, "/work/app"), DIRECT_ID)).toEqual({
			backend: DIRECT,
			nativeId: DIRECT_ID,
			cwd: "/work/app",
		});
		const upper = "direct:3F1C2A9E-8B7D-4C6E-9A51-0D2E4F6B8C13";
		expect(nativeCliResume(DIRECT, handle(DIRECT, upper), upper)).not.toBeNull();
	});

	it("allows a colon only in Direct API's own direct:<UUID>", () => {
		for (const id of ["direct:../x", "direct:momo-7", "direct:", `${DIRECT_ID}0`, "direct:a/b", "direct:C:\\x"])
			expect(nativeCliResume(DIRECT, handle(DIRECT, id), id), id).toBeNull();
		// Another backend's ids never carry one, a direct-looking one included.
		expect(nativeCliResume(CODEX, handle(CODEX, DIRECT_ID), DIRECT_ID)).toBeNull();
		expect(nativeCliResume(CODEX, handle(CODEX, "C:secret"), "C:secret")).toBeNull();
		expect(nativeCliResume(CODEX, handle(CODEX, "thread_1"), "thread_1")).toEqual({
			backend: CODEX,
			nativeId: "thread_1",
		});
	});

	it("refuses a recorded folder that is relative, climbs out or is not a string", () => {
		for (const cwd of ["project", "./project", "/work/../etc", "C:\\work\\..\\x", "/work/./x", 7, "\\\\host", "//x"])
			expect(nativeCliResume(CODEX, handle(CODEX, "thread_1", cwd), "thread_1"), String(cwd)).toBeNull();
		for (const cwd of ["/work/app", "C:\\Users\\dev\\app", "D:/repo", "\\\\server\\share\\repo"])
			expect(nativeCliResume(CODEX, handle(CODEX, "thread_1", cwd), "thread_1")?.cwd).toBe(cwd);
	});
});

describe("isCleanAbsoluteFolder", () => {
	it("takes POSIX, drive and UNC absolute paths without dot segments or NUL", () => {
		expect(isCleanAbsoluteFolder("/")).toBe(true);
		expect(isCleanAbsoluteFolder("/a/b..c")).toBe(true);
		expect(isCleanAbsoluteFolder("/a/\0b")).toBe(false);
		expect(isCleanAbsoluteFolder("C:relative")).toBe(false);
		expect(isCleanAbsoluteFolder("")).toBe(false);
	});
});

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
