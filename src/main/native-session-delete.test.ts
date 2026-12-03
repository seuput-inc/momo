import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { ipcErrorCode } from "../shared/ipc-error-codes";
import { isDeletableSessionPath, isNativeSessionId } from "../shared/native-session";
import { cliJournalId, deleteNativeSessionJournals, nativeJournalStems } from "./native-session-delete";
import { SessionIndex } from "./session-index";

const tempDirs: string[] = [];

async function makeTempDir(prefix: string): Promise<string> {
	const dir = await fs.mkdtemp(path.join(os.tmpdir(), prefix));
	tempDirs.push(dir);
	return dir;
}

afterEach(async () => {
	while (tempDirs.length > 0) {
		const dir = tempDirs.pop()!;
		await fs.rm(dir, { recursive: true, force: true });
	}
});

describe("native session id validation", () => {
	it("accepts Provider CLI and Direct API native session ids", () => {
		for (const id of [
			"277bc529-d93a-421b-8f06-a35b3235d9c0",
			"momo-pending-0a1b2c3d",
			"thread_019abcdef",
			"direct:sess-42",
			"cli-antigravity-0123456789abcdef0123456789abcdef",
		]) {
			expect(isNativeSessionId(id)).toBe(true);
			expect(isDeletableSessionPath(id)).toBe(true);
		}
		expect(isDeletableSessionPath("/Users/test/.omp/agent/sessions/proj/one.jsonl")).toBe(true);
	});

	it("rejects path traversal, arbitrary paths, tab placeholders, and WSL refs", () => {
		for (const bad of [
			"",
			" ",
			" leading",
			"trailing ",
			".",
			"..",
			"../secret",
			"foo/../bar",
			"foo..bar",
			"/etc/passwd",
			"/Users/test/notes.txt",
			"C:\\Windows\\System32\\cmd.exe",
			"tab:01JXYZ",
			"momo-wsl:Ubuntu:/s/a.jsonl",
			"momo-wsl:Ubuntu:native-id",
			"plain.jsonl",
			"PLAIN.JSONL",
		]) {
			expect(isNativeSessionId(bad)).toBe(false);
		}
		for (const bad of [
			"",
			"../secret",
			"/etc/passwd",
			"C:\\Windows\\System32\\cmd.exe",
			"tab:01JXYZ",
			"momo-wsl:Ubuntu:native-id",
		]) {
			expect(isDeletableSessionPath(bad)).toBe(false);
		}
	});
});

describe("deleteNativeSessionJournals", () => {
	it("deletes Provider CLI and Direct API journal files inside journalsDir with no backup left behind", async () => {
		const journalsDir = await makeTempDir("momo-journals-");
		const nativeId = "277bc529-d93a-421b-8f06-a35b3235d9c0";
		const agyJournal = path.join(journalsDir, `${cliJournalId("antigravity", nativeId)}.jsonl`);
		const claudeJournal = path.join(journalsDir, `${cliJournalId("claude_code", nativeId)}.jsonl`);
		const unrelated = path.join(journalsDir, `${cliJournalId("antigravity", "other-session")}.jsonl`);
		await fs.writeFile(agyJournal, '{"type":"header"}\n');
		await fs.writeFile(claudeJournal, '{"type":"header"}\n');
		await fs.writeFile(unrelated, '{"type":"header"}\n');

		await deleteNativeSessionJournals(nativeId, journalsDir);

		expect(await fs.readdir(journalsDir)).toEqual([path.basename(unrelated)]);

		// Direct API session id (`direct:<stem>`):
		const directFile = path.join(journalsDir, "sess-42.jsonl");
		await fs.writeFile(directFile, '{"type":"header"}\n');
		await deleteNativeSessionJournals("direct:sess-42", journalsDir);
		expect(await fs.readdir(journalsDir)).toEqual([path.basename(unrelated)]);

		// Idempotent when no journal file exists yet:
		await expect(deleteNativeSessionJournals("momo-pending-never-flushed", journalsDir)).resolves.toBeUndefined();
	});

	it("refuses symlinks and arbitrary paths outside journalsDir", async () => {
		const base = await makeTempDir("momo-journals-escape-");
		const journalsDir = path.join(base, "agent-journals");
		await fs.mkdir(journalsDir, { recursive: true });
		const outside = path.join(base, "secret.jsonl");
		await fs.writeFile(outside, "keep me\n");

		// Symlink placed at the exact expected journal path pointing outside journalsDir:
		const nativeId = "symlink-victim";
		const linkPath = path.join(journalsDir, `${cliJournalId("antigravity", nativeId)}.jsonl`);
		await fs.symlink(outside, linkPath);

		const symlinkErr = await deleteNativeSessionJournals(nativeId, journalsDir).catch((e: unknown) => e);
		expect(ipcErrorCode(symlinkErr)).toBe("invalid_session_path");
		expect(await fs.readFile(outside, "utf8")).toBe("keep me\n");

		// Path traversal / arbitrary paths rejected before touching disk:
		const traversalErr = await deleteNativeSessionJournals("../secret", journalsDir).catch((e: unknown) => e);
		expect(ipcErrorCode(traversalErr)).toBe("invalid_session_path");
		expect(await fs.readFile(outside, "utf8")).toBe("keep me\n");
		expect(() => nativeJournalStems("/etc/passwd")).toThrow("[invalid_session_path]");
	});

	it("SessionIndex.deleteSession deletes Provider CLI journals and still rejects outside paths", async () => {
		const base = await makeTempDir("momo-index-native-");
		const sessionsDir = path.join(base, "sessions");
		const journalsDir = path.join(base, "agent-journals");
		await fs.mkdir(sessionsDir, { recursive: true });
		await fs.mkdir(journalsDir, { recursive: true });
		const outside = path.join(base, "outside.jsonl");
		await fs.writeFile(outside, "{}\n");

		const nativeId = "agy-session-123";
		const journalFile = path.join(journalsDir, `${cliJournalId("antigravity", nativeId)}.jsonl`);
		await fs.writeFile(journalFile, '{"type":"header"}\n');

		const index = new SessionIndex(
			sessionsDir,
			base,
			null,
			path.resolve("resources/gui-bridge"),
			undefined,
			undefined,
			journalsDir,
		);
		await index.deleteSession(nativeId);
		expect(await fs.readdir(journalsDir)).toEqual([]);

		// Outside `.jsonl` path is still refused with invalid_session_path:
		const outsideErr = await index.deleteSession(outside).catch((e: unknown) => e);
		expect(ipcErrorCode(outsideErr)).toBe("invalid_session_path");
		expect(await fs.readFile(outside, "utf8")).toBe("{}\n");

		// WSL ref is still refused with wsl_session_unavailable:
		const wslErr = await index.deleteSession("momo-wsl:Ubuntu:abc").catch((e: unknown) => e);
		expect(ipcErrorCode(wslErr)).toBe("wsl_session_unavailable");
	});
});
