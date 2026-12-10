import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { ipcErrorCode } from "../shared/ipc-error-codes";
import type { IpcAgentBackendId } from "../shared/ipc-types";
import { isDeletableSessionPath, isNativeSessionId } from "../shared/native-session";
import {
	cliJournalId,
	deleteNativeSessionJournal,
	nativeJournalStem,
	parseNativeSessionOwner,
	resolveNativeDeleteOwner,
} from "./native-session-delete";
import { SessionIndex } from "./session-index";

const tempDirs: string[] = [];

async function makeTempDir(prefix: string): Promise<string> {
	const dir = await fs.mkdtemp(path.join(os.tmpdir(), prefix));
	tempDirs.push(dir);
	return dir;
}

function journalHeaderLine(journalId: string, backend: IpcAgentBackendId): string {
	return `${JSON.stringify({
		type: "header",
		version: 1,
		journalId,
		backend,
		createdAtMs: 1_700_000_000_000,
	})}\n`;
}

function ownerFor(backend: Exclude<IpcAgentBackendId, { kind: "omp" }>, nativeId: string) {
	return { backend, resumeHandle: { backend, nativeId } };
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

describe("deleteNativeSessionJournal (B1 + B2)", () => {
	it("deletes ONLY the target backend's journal and leaves another backend sharing the same native ID 100% untouched (B1)", async () => {
		const profileRoot = await makeTempDir("momo-profile-");
		const journalsDir = path.join(profileRoot, "agent-journals");
		await fs.mkdir(journalsDir, { recursive: true });

		const sharedNativeId = "277bc529-d93a-421b-8f06-a35b3235d9c0";
		const agyBackend: Exclude<IpcAgentBackendId, { kind: "omp" }> = {
			kind: "provider_cli",
			provider: "antigravity",
		};
		const claudeBackend: Exclude<IpcAgentBackendId, { kind: "omp" }> = {
			kind: "provider_cli",
			provider: "claude_code",
		};
		const agyStem = cliJournalId("antigravity", sharedNativeId);
		const claudeStem = cliJournalId("claude_code", sharedNativeId);
		const agyJournal = path.join(journalsDir, `${agyStem}.jsonl`);
		const claudeJournal = path.join(journalsDir, `${claudeStem}.jsonl`);
		const rawSameName = path.join(journalsDir, `${sharedNativeId}.jsonl`);
		await fs.writeFile(agyJournal, journalHeaderLine(agyStem, agyBackend));
		await fs.writeFile(claudeJournal, journalHeaderLine(claudeStem, claudeBackend));
		await fs.writeFile(rawSameName, '{"plain":"keep"}\n');

		// Delete ONLY Antigravity's session:
		await deleteNativeSessionJournal(sharedNativeId, ownerFor(agyBackend, sharedNativeId), profileRoot);

		// Claude Code's journal with the EXACT SAME native ID and the raw file MUST remain untouched!
		expect((await fs.readdir(journalsDir)).sort()).toEqual(
			[path.basename(rawSameName), path.basename(claudeJournal)].sort(),
		);
		expect(await fs.readFile(claudeJournal, "utf8")).toBe(journalHeaderLine(claudeStem, claudeBackend));
		expect(await fs.readFile(rawSameName, "utf8")).toBe('{"plain":"keep"}\n');

		// Direct API session id (`direct:<stem>`) deletes only when header backend matches:
		const anthropicDirect: Exclude<IpcAgentBackendId, { kind: "omp" }> = {
			kind: "direct_api",
			provider: "anthropic",
		};
		const openaiDirect: Exclude<IpcAgentBackendId, { kind: "omp" }> = {
			kind: "direct_api",
			provider: "open_ai",
		};
		const directFile = path.join(journalsDir, "sess-42.jsonl");
		await fs.writeFile(directFile, journalHeaderLine("sess-42", anthropicDirect));

		// Wrong Direct API provider is refused without deleting:
		const wrongProviderErr = await deleteNativeSessionJournal(
			"direct:sess-42",
			ownerFor(openaiDirect, "direct:sess-42"),
			profileRoot,
		).catch((e: unknown) => e);
		expect(ipcErrorCode(wrongProviderErr)).toBe("invalid_session_path");
		expect(await fs.readFile(directFile, "utf8")).toBe(journalHeaderLine("sess-42", anthropicDirect));

		// Matching Direct API provider deletes cleanly:
		await deleteNativeSessionJournal("direct:sess-42", ownerFor(anthropicDirect, "direct:sess-42"), profileRoot);
		expect((await fs.readdir(journalsDir)).sort()).toEqual(
			[path.basename(rawSameName), path.basename(claudeJournal)].sort(),
		);

		// Idempotent when no journal file exists yet for a verified owner:
		await expect(
			deleteNativeSessionJournal(
				"momo-pending-never-flushed",
				ownerFor(agyBackend, "momo-pending-never-flushed"),
				profileRoot,
			),
		).resolves.toBeUndefined();
	});

	it("refuses deletion when owner metadata or on-disk journal header cannot be uniquely verified (B1)", async () => {
		const profileRoot = await makeTempDir("momo-profile-verify-");
		const journalsDir = path.join(profileRoot, "agent-journals");
		await fs.mkdir(journalsDir, { recursive: true });

		const nativeId = "shared-id-99";
		const claudeBackend: Exclude<IpcAgentBackendId, { kind: "omp" }> = {
			kind: "provider_cli",
			provider: "claude_code",
		};
		const codexBackend: Exclude<IpcAgentBackendId, { kind: "omp" }> = {
			kind: "provider_cli",
			provider: "codex",
		};
		const stem = cliJournalId("claude_code", nativeId);
		const file = path.join(journalsDir, `${stem}.jsonl`);
		await fs.writeFile(file, journalHeaderLine(stem, claudeBackend));

		// Missing owner metadata:
		const missingErr = await deleteNativeSessionJournal(nativeId, undefined, profileRoot).catch((e: unknown) => e);
		expect(ipcErrorCode(missingErr)).toBe("invalid_session_path");

		// Mismatched resumeHandle backend:
		const mismatchBackendErr = await deleteNativeSessionJournal(
			nativeId,
			{ backend: claudeBackend, resumeHandle: { backend: codexBackend, nativeId } },
			profileRoot,
		).catch((e: unknown) => e);
		expect(ipcErrorCode(mismatchBackendErr)).toBe("invalid_session_path");

		// Mismatched resumeHandle nativeId:
		const mismatchIdErr = await deleteNativeSessionJournal(
			nativeId,
			{ backend: claudeBackend, resumeHandle: { backend: claudeBackend, nativeId: "other-id" } },
			profileRoot,
		).catch((e: unknown) => e);
		expect(ipcErrorCode(mismatchIdErr)).toBe("invalid_session_path");

		// OMP backend refused:
		expect(
			parseNativeSessionOwner(nativeId, {
				backend: { kind: "omp" },
				resumeHandle: { backend: { kind: "omp" }, nativeId },
			}),
		).toBeNull();

		// File still untouched after all refusals:
		expect(await fs.readFile(file, "utf8")).toBe(journalHeaderLine(stem, claudeBackend));

		// File with wrong/plain JSONL header (not a matching Momo JournalHeader) is refused without deleting:
		const plainFile = path.join(journalsDir, "plain-file.jsonl");
		await fs.writeFile(plainFile, '{"type":"other","journalId":"plain-file"}\n');
		const anthropicDirect: Exclude<IpcAgentBackendId, { kind: "omp" }> = {
			kind: "direct_api",
			provider: "anthropic",
		};
		const badHeaderErr = await deleteNativeSessionJournal(
			"direct:plain-file",
			ownerFor(anthropicDirect, "direct:plain-file"),
			profileRoot,
		).catch((e: unknown) => e);
		expect(ipcErrorCode(badHeaderErr)).toBe("invalid_session_path");
		expect(await fs.readFile(plainFile, "utf8")).toBe('{"type":"other","journalId":"plain-file"}\n');

		// resolveNativeDeleteOwner cross-checks live holders:
		expect(() =>
			resolveNativeDeleteOwner(nativeId, undefined, [
				ownerFor(claudeBackend, nativeId),
				ownerFor(codexBackend, nativeId),
			]),
		).toThrow("[invalid_session_path]");
		expect(() =>
			resolveNativeDeleteOwner(nativeId, ownerFor(codexBackend, nativeId), [ownerFor(claudeBackend, nativeId)]),
		).toThrow("[invalid_session_path]");
		expect(resolveNativeDeleteOwner(nativeId, undefined, [ownerFor(claudeBackend, nativeId)])).toEqual(
			ownerFor(claudeBackend, nativeId),
		);
		expect(nativeJournalStem(ownerFor(claudeBackend, nativeId))).toBe(stem);
	});

	it("refuses a header Rust's JournalHeader would not read: missing or invalid version and createdAtMs (B1)", async () => {
		const profileRoot = await makeTempDir("momo-profile-header-");
		const journalsDir = path.join(profileRoot, "agent-journals");
		await fs.mkdir(journalsDir, { recursive: true });
		const backend: Exclude<IpcAgentBackendId, { kind: "omp" }> = { kind: "provider_cli", provider: "codex" };
		const nativeId = "header-check";
		const stem = cliJournalId("codex", nativeId);
		const file = path.join(journalsDir, `${stem}.jsonl`);
		const base = { type: "header", journalId: stem, backend };
		for (const bad of [
			{ ...base, createdAtMs: 1 },
			{ ...base, version: 1 },
			{ ...base, version: 0, createdAtMs: 1 },
			{ ...base, version: 1.5, createdAtMs: 1 },
			{ ...base, version: "1", createdAtMs: 1 },
			{ ...base, version: 1, createdAtMs: -1 },
			{ ...base, version: 1, createdAtMs: 1.25 },
			{ ...base, version: 1, createdAtMs: "1700000000000" },
			{ ...base, version: 1, createdAtMs: 1, metadata: { tab: 7 } },
			{ ...base, version: 1, createdAtMs: 1, metadata: null },
			{ ...base, version: 1, createdAtMs: 1, cwd: 3 },
		]) {
			const line = `${JSON.stringify(bad)}
`;
			await fs.writeFile(file, line);
			const error = await deleteNativeSessionJournal(nativeId, ownerFor(backend, nativeId), profileRoot).catch(
				(e: unknown) => e,
			);
			expect(ipcErrorCode(error)).toBe("invalid_session_path");
			expect(await fs.readFile(file, "utf8")).toBe(line);
		}
		await fs.writeFile(
			file,
			`${JSON.stringify({ ...base, version: 1, createdAtMs: 0, cwd: "/w", metadata: { tab: "main" } })}
`,
		);
		await deleteNativeSessionJournal(nativeId, ownerFor(backend, nativeId), profileRoot);
		await expect(fs.access(file)).rejects.toThrow();
	});

	it("refuses immediately when agent-journals itself is a symlink pointing to an external directory (B2)", async () => {
		const profileRoot = await makeTempDir("momo-profile-root-");
		const externalDir = await makeTempDir("momo-external-journals-");
		const agyBackend: Exclude<IpcAgentBackendId, { kind: "omp" }> = {
			kind: "provider_cli",
			provider: "antigravity",
		};
		const nativeId = "escaped-root-session";
		const stem = cliJournalId("antigravity", nativeId);
		const externalJournal = path.join(externalDir, `${stem}.jsonl`);
		await fs.writeFile(externalJournal, journalHeaderLine(stem, agyBackend));

		// Redirect `<profileRoot>/agent-journals` to an external directory via symlink:
		await fs.symlink(externalDir, path.join(profileRoot, "agent-journals"));

		const rootEscapeErr = await deleteNativeSessionJournal(
			nativeId,
			ownerFor(agyBackend, nativeId),
			profileRoot,
		).catch((e: unknown) => e);
		expect(ipcErrorCode(rootEscapeErr)).toBe("invalid_session_path");
		// External journal MUST remain completely intact:
		expect(await fs.readFile(externalJournal, "utf8")).toBe(journalHeaderLine(stem, agyBackend));
	});

	it("refuses file symlinks and path traversal inside a real agent-journals directory (B2)", async () => {
		const profileRoot = await makeTempDir("momo-journals-escape-");
		const journalsDir = path.join(profileRoot, "agent-journals");
		await fs.mkdir(journalsDir, { recursive: true });
		const outside = path.join(profileRoot, "secret.jsonl");
		const agyBackend: Exclude<IpcAgentBackendId, { kind: "omp" }> = {
			kind: "provider_cli",
			provider: "antigravity",
		};
		const nativeId = "symlink-victim";
		const stem = cliJournalId("antigravity", nativeId);
		await fs.writeFile(outside, journalHeaderLine(stem, agyBackend));

		// Symlink placed at the exact expected journal path pointing outside journalsDir:
		const linkPath = path.join(journalsDir, `${stem}.jsonl`);
		await fs.symlink(outside, linkPath);

		const symlinkErr = await deleteNativeSessionJournal(nativeId, ownerFor(agyBackend, nativeId), profileRoot).catch(
			(e: unknown) => e,
		);
		expect(ipcErrorCode(symlinkErr)).toBe("invalid_session_path");
		expect(await fs.readFile(outside, "utf8")).toBe(journalHeaderLine(stem, agyBackend));

		// Path traversal / arbitrary paths rejected before touching disk:
		const traversalErr = await deleteNativeSessionJournal(
			"../secret",
			ownerFor(agyBackend, "../secret"),
			profileRoot,
		).catch((e: unknown) => e);
		expect(ipcErrorCode(traversalErr)).toBe("invalid_session_path");
		expect(await fs.readFile(outside, "utf8")).toBe(journalHeaderLine(stem, agyBackend));
	});

	it("SessionIndex.deleteSession deletes only a verified Provider CLI journal and rejects unverified or outside paths", async () => {
		const base = await makeTempDir("momo-index-native-");
		const sessionsDir = path.join(base, "sessions");
		const journalsDir = path.join(base, "agent-journals");
		await fs.mkdir(sessionsDir, { recursive: true });
		await fs.mkdir(journalsDir, { recursive: true });
		const outside = path.join(base, "outside.jsonl");
		await fs.writeFile(outside, "{}\n");

		const nativeId = "agy-session-123";
		const agyBackend: Exclude<IpcAgentBackendId, { kind: "omp" }> = {
			kind: "provider_cli",
			provider: "antigravity",
		};
		const claudeBackend: Exclude<IpcAgentBackendId, { kind: "omp" }> = {
			kind: "provider_cli",
			provider: "claude_code",
		};
		const agyStem = cliJournalId("antigravity", nativeId);
		const claudeStem = cliJournalId("claude_code", nativeId);
		const agyJournal = path.join(journalsDir, `${agyStem}.jsonl`);
		const claudeJournal = path.join(journalsDir, `${claudeStem}.jsonl`);
		await fs.writeFile(agyJournal, journalHeaderLine(agyStem, agyBackend));
		await fs.writeFile(claudeJournal, journalHeaderLine(claudeStem, claudeBackend));

		const index = new SessionIndex(
			sessionsDir,
			base,
			null,
			path.resolve("resources/gui-bridge"),
			undefined,
			undefined,
			base,
		);

		// Unverified native delete is refused without touching either file:
		const unverifiedErr = await index.deleteSession(nativeId).catch((e: unknown) => e);
		expect(ipcErrorCode(unverifiedErr)).toBe("invalid_session_path");
		expect((await fs.readdir(journalsDir)).sort()).toEqual(
			[path.basename(agyJournal), path.basename(claudeJournal)].sort(),
		);

		// Verified native delete removes ONLY Antigravity's journal and leaves Claude's intact:
		await index.deleteSession(nativeId, ownerFor(agyBackend, nativeId));
		expect(await fs.readdir(journalsDir)).toEqual([path.basename(claudeJournal)]);

		// Outside `.jsonl` path is still refused with invalid_session_path:
		const outsideErr = await index.deleteSession(outside).catch((e: unknown) => e);
		expect(ipcErrorCode(outsideErr)).toBe("invalid_session_path");
		expect(await fs.readFile(outside, "utf8")).toBe("{}\n");

		// WSL ref is still refused with wsl_session_unavailable:
		const wslErr = await index.deleteSession("momo-wsl:Ubuntu:abc").catch((e: unknown) => e);
		expect(ipcErrorCode(wslErr)).toBe("wsl_session_unavailable");
	});

	it("deletes leftover previousPendingId journal alongside the promoted journal and fires onNativeChanged", async () => {
		const base = await makeTempDir("momo-index-pending-");
		const sessionsDir = path.join(base, "sessions");
		const journalsDir = path.join(base, "agent-journals");
		await fs.mkdir(sessionsDir, { recursive: true });
		await fs.mkdir(journalsDir, { recursive: true });

		const claudeBackend: Exclude<IpcAgentBackendId, { kind: "omp" }> = {
			kind: "provider_cli",
			provider: "claude_code",
		};
		const codexBackend: Exclude<IpcAgentBackendId, { kind: "omp" }> = {
			kind: "provider_cli",
			provider: "codex",
		};
		const pendingId = "momo-pending-worker-256";
		const confirmedId = "550e8400-e29b-41d4-a716-446655440256";
		const pendingStem = cliJournalId("claude_code", pendingId);
		const confirmedStem = cliJournalId("claude_code", confirmedId);
		const codexStem = cliJournalId("codex", pendingId);

		await fs.writeFile(path.join(journalsDir, `${pendingStem}.jsonl`), journalHeaderLine(pendingStem, claudeBackend));
		await fs.writeFile(
			path.join(journalsDir, `${confirmedStem}.jsonl`),
			`${JSON.stringify({
				type: "header",
				version: 1,
				journalId: confirmedStem,
				backend: claudeBackend,
				createdAtMs: 1_700_000_000_000,
				metadata: {
					catalogNativeId: confirmedId,
					previousPendingId: pendingId,
				},
			})}\n`,
		);
		await fs.writeFile(path.join(journalsDir, `${codexStem}.jsonl`), journalHeaderLine(codexStem, codexBackend));

		const index = new SessionIndex(
			sessionsDir,
			base,
			null,
			path.resolve("resources/gui-bridge"),
			undefined,
			undefined,
			base,
		);
		let nativeChanged = 0;
		index.onNativeChanged = () => {
			nativeChanged += 1;
		};

		await index.deleteSession(confirmedId, ownerFor(claudeBackend, confirmedId));

		expect(nativeChanged).toBe(1);
		expect(await fs.readdir(journalsDir)).toEqual([`${codexStem}.jsonl`]);
	});
});
