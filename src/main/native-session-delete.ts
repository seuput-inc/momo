/**
 * Real deletion of Momo's persisted session journal(s) for Provider CLI and Direct API sessions under
 * `<userData>/agent-journals/` (`native/momo/crates/core/src/agent/journal.rs`).
 *
 * Strict containment is mandatory: every candidate filename stem is derived deterministically from validated
 * characters only, verified inside `journalsDir` via `resolveSessionPathWithinRoot` (realpath + symlink check)
 * and `lstatSync` (regular non-symlink file), then unlinked directly with no backup/trash copy.
 */
import { createHash } from "node:crypto";
import { lstatSync } from "node:fs";
import * as fs from "node:fs/promises";
import { join } from "node:path";
import { resolveSessionPathWithinRoot } from "../../resources/gui-bridge/stock-helper/session-path";
import { codedError } from "../shared/ipc-error-codes";
import { isNativeSessionId } from "../shared/native-session";

/** Canonical names of Provider CLI backends in Rust (`BackendId::canonical_name`, `agent/types.rs`). */
const CLI_BACKEND_NAMES = ["claude_code", "codex", "antigravity", "generic_pty"] as const;

/** Rust `validate_journal_id` (`agent/journal.rs`): single safe filename stem, at most 128 chars. */
const VALID_JOURNAL_STEM_RE = /^[A-Za-z0-9._-]{1,128}$/;

function errorCode(error: unknown): string | undefined {
	return typeof error === "object" && error !== null && "code" in error && typeof error.code === "string"
		? error.code
		: undefined;
}

/** Matches Rust `cli_journal_id(backend, native_id)` (`native/momo/crates/core/src/agent/journal.rs`). */
export function cliJournalId(backendName: (typeof CLI_BACKEND_NAMES)[number], nativeId: string): string {
	const hex = createHash("sha256").update(`${backendName}:${nativeId.trim()}`).digest("hex").slice(0, 32);
	return `cli-${backendName}-${hex}`;
}

/**
 * Candidate `<stem>` filenames under `<userData>/agent-journals/` that could belong to `nativeId`:
 * - Direct API journal stem (`direct:<id>` -> `<id>`, or an already-hashed `cli-<backend>-<hex>` stem)
 * - Every Provider CLI hashed journal stem (`cli-<backend>-<sha256_16bytes_hex>`)
 */
export function nativeJournalStems(nativeId: string): string[] {
	if (!isNativeSessionId(nativeId)) throw codedError("invalid_session_path", "Invalid session path");
	const stems = new Set<string>();
	const direct = nativeId.startsWith("direct:") ? nativeId.slice("direct:".length) : nativeId;
	if (direct && direct !== "." && direct !== ".." && VALID_JOURNAL_STEM_RE.test(direct)) {
		stems.add(direct);
	}
	for (const backend of CLI_BACKEND_NAMES) {
		stems.add(cliJournalId(backend, nativeId));
	}
	return [...stems];
}

/**
 * Deletes every matching Momo journal file for a Provider CLI or Direct API session inside `journalsDir`.
 * Missing journal files (e.g. a session that never flushed a journal yet) succeed cleanly; symlinks or any
 * path escaping `journalsDir` are refused.
 */
export async function deleteNativeSessionJournals(nativeId: string, journalsDir: string): Promise<void> {
	const stems = nativeJournalStems(nativeId);
	for (const stem of stems) {
		const candidate = join(journalsDir, `${stem}.jsonl`);
		const verified = resolveSessionPathWithinRoot(candidate, journalsDir);
		if (!verified) throw codedError("invalid_session_path", "Invalid session path");
		let stat: ReturnType<typeof lstatSync>;
		try {
			stat = lstatSync(verified.sessionPath);
		} catch (error) {
			if (errorCode(error) === "ENOENT") continue;
			throw error;
		}
		if (stat.isSymbolicLink() || !stat.isFile()) {
			throw codedError("invalid_session_path", "Invalid session path");
		}
		try {
			await fs.unlink(verified.sessionPath);
		} catch (error) {
			if (errorCode(error) !== "ENOENT") throw error;
		}
	}
}
