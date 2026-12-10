/**
 * Real deletion of Momo's persisted session journal for a single verified Provider CLI or Direct API session
 * under `<profileRoot>/agent-journals/` (`native/momo/crates/agent/src/agent/journal.rs`).
 *
 * Security invariants:
 * 1. Exact single-backend ownership (B1): requires verified `(backend, resumeHandle)` matching Rust's
 *    `AdapterRegistry::journal_id(backend, session)` (`agent/registry.rs:294`) and validates the on-disk
 *    `JournalHeader` (`agent/journal.rs:580`) matches the exact `journalId` and `backend` before unlinking.
 *    Never probes multiple CLI backends or raw filenames blindly.
 * 2. Trusted profile root boundary (B2): verifies `<profileRoot>/agent-journals` itself via `lstatSync`
 *    (non-symlink, real directory) and `realpathSync.native` strictly contained inside the trusted profile root
 *    both before opening and immediately before synchronous `unlinkSync`, refusing macOS symlinks, Windows
 *    junctions, symlinked files (`O_NOFOLLOW`), and inode swaps.
 */
import { createHash } from "node:crypto";
import { closeSync, constants, fstatSync, lstatSync, openSync, readSync, realpathSync, unlinkSync } from "node:fs";
import { basename, dirname, isAbsolute, join, resolve, sep } from "node:path";
import { resolveSessionPathWithinRoot } from "../../resources/gui-bridge/stock-helper/session-path";
import { ipcBackendsEqual } from "../shared/account-channels";
import { parseIpcAgentBackendId } from "../shared/agent-backend-channels";
import { codedError } from "../shared/ipc-error-codes";
import type { IpcAgentBackendId } from "../shared/ipc-types";
import { isNativeSessionId, type NativeSessionDeleteTarget } from "../shared/native-session";

const realPathNative = typeof realpathSync.native === "function" ? realpathSync.native : realpathSync;

/** Rust `validate_journal_id` (`agent/journal.rs`): single safe filename stem, at most 128 chars. */
const VALID_JOURNAL_STEM_RE = /^[A-Za-z0-9._-]{1,128}$/;

/** Cap header line reads to prevent memory abuse on malformed files. */
const MAX_HEADER_LINE_BYTES = 64 * 1024;

export interface VerifiedNativeSessionOwner {
	backend: Exclude<IpcAgentBackendId, { kind: "omp" }>;
	resumeHandle: {
		backend: Exclude<IpcAgentBackendId, { kind: "omp" }>;
		nativeId: string;
	};
}

export interface DeletedNativeJournal {
	journalRef: string;
	pendingNativeId?: string;
	pendingJournalRef?: string;
}

/** Matches Rust `BackendId::canonical_name` (`native/momo/crates/agent/src/agent/types.rs`). */
export function canonicalBackendName(backend: Exclude<IpcAgentBackendId, { kind: "omp" }>): string {
	if (backend.kind === "provider_cli") return backend.provider;
	switch (backend.provider) {
		case "anthropic":
			return "anthropic";
		case "open_ai":
			return "openai";
		case "google":
			return "google";
		case "open_router":
			return "openrouter";
		case "open_ai_compatible":
			return "openai_compatible";
	}
}

/** Matches Rust `crate::sessions::journal_ref(backend, &journal_id)` (`momo-journal:<backend>:<stem>`). */
export function nativeJournalRef(owner: VerifiedNativeSessionOwner): string {
	return `momo-journal:${canonicalBackendName(owner.backend)}:${nativeJournalStem(owner)}`;
}

function errorCode(error: unknown): string | undefined {
	return typeof error === "object" && error !== null && "code" in error && typeof error.code === "string"
		? error.code
		: undefined;
}

function normalizeDriveCase(p: string): string {
	if (process.platform !== "win32") return p;
	return /^[a-z]:/.test(p) ? `${p[0]!.toUpperCase()}${p.slice(1)}` : p;
}

function isStrictlyInsideRoot(realTarget: string, realRoot: string): boolean {
	const target = normalizeDriveCase(realTarget);
	const root = normalizeDriveCase(realRoot);
	const prefix = root.endsWith(sep) ? root : `${root}${sep}`;
	if (target.length <= prefix.length) return false;
	return target.startsWith(prefix);
}

/** Matches Rust `cli_journal_id(backend, native_id)` (`native/momo/crates/agent/src/agent/journal.rs`). */
export function cliJournalId(
	backendName: "claude_code" | "codex" | "antigravity" | "generic_pty",
	nativeId: string,
): string {
	const hex = createHash("sha256").update(`${backendName}:${nativeId.trim()}`).digest("hex").slice(0, 32);
	return `cli-${backendName}-${hex}`;
}

/** Matches Rust `parse_direct_journal_id(native_id)` (`native/momo/crates/agent/src/agent/journal.rs`). */
export function parseDirectJournalId(nativeId: string): string {
	return nativeId.startsWith("direct:") ? nativeId.slice("direct:".length) : nativeId;
}

/**
 * Validates and extracts a single unambiguous `(backend, resumeHandle)` owner for `sessionPath`.
 * Returns `null` when `sessionPath` is not a native session ID, `backend` is absent/OMP/invalid, or
 * `resumeHandle` does not carry the same backend and `nativeId === sessionPath`.
 */
export function parseNativeSessionOwner(
	sessionPath: string,
	target?: NativeSessionDeleteTarget | null,
): VerifiedNativeSessionOwner | null {
	if (!isNativeSessionId(sessionPath) || !target) return null;
	const backend = parseIpcAgentBackendId(target.backend);
	if (!backend || backend.kind === "omp") return null;
	if (!target.resumeHandle || typeof target.resumeHandle !== "object") return null;
	const handle = target.resumeHandle as Record<string, unknown>;
	const handleBackend = parseIpcAgentBackendId(handle.backend);
	if (!handleBackend || handleBackend.kind === "omp" || !ipcBackendsEqual(handleBackend, backend)) return null;
	const handleNativeId = typeof handle.nativeId === "string" ? handle.nativeId : null;
	if (!handleNativeId || handleNativeId !== sessionPath) return null;
	return {
		backend,
		resumeHandle: { backend: handleBackend, nativeId: handleNativeId },
	};
}

/**
 * Host-side resolution and cross-check of a native session delete target against any live tabs currently
 * holding `sessionPath` on this computer.
 * - If multiple live tabs hold `sessionPath` under different backends, refuses (ambiguous owner).
 * - If a live tab holds `sessionPath` and the caller supplied conflicting metadata, refuses.
 * - If no live tab holds `sessionPath`, requires the caller's complete verified `(backend, resumeHandle)`.
 */
export function resolveNativeDeleteOwner(
	sessionPath: string,
	requested: NativeSessionDeleteTarget | undefined,
	liveHolders: readonly NativeSessionDeleteTarget[],
): VerifiedNativeSessionOwner {
	if (!isNativeSessionId(sessionPath)) {
		throw codedError("invalid_session_path", "Invalid session path");
	}
	const hasRequestedFields = Boolean(
		requested && (requested.backend !== undefined || requested.resumeHandle !== undefined),
	);
	const parsedRequested = parseNativeSessionOwner(sessionPath, requested);
	if (hasRequestedFields && !parsedRequested) {
		throw codedError("invalid_session_path", "Invalid native session owner metadata");
	}

	let liveOwner: VerifiedNativeSessionOwner | null = null;
	for (const holder of liveHolders) {
		const parsed = parseNativeSessionOwner(sessionPath, holder);
		if (!parsed) {
			// A live tab holds this native session id without verifiable non-OMP ownership — refuse blindly deleting.
			throw codedError("invalid_session_path", "Cannot uniquely verify live native session owner");
		}
		if (liveOwner && !ipcBackendsEqual(liveOwner.backend, parsed.backend)) {
			throw codedError("invalid_session_path", "Multiple backends hold this native session id");
		}
		liveOwner = parsed;
	}

	if (liveOwner) {
		if (parsedRequested && !ipcBackendsEqual(liveOwner.backend, parsedRequested.backend)) {
			throw codedError("invalid_session_path", "Requested backend does not match live session owner");
		}
		return liveOwner;
	}

	if (!parsedRequested) {
		throw codedError("invalid_session_path", "Native session deletion requires verified backend and resumeHandle");
	}
	return parsedRequested;
}

/**
 * Matches Rust `AdapterRegistry::journal_id(backend, session)` (`native/momo/crates/agent/src/agent/registry.rs:294`).
 * Produces the ONE deterministic journal stem for `(backend, nativeId)`.
 */
export function nativeJournalStem(owner: VerifiedNativeSessionOwner): string {
	const nativeId = owner.resumeHandle.nativeId;
	if (!isNativeSessionId(nativeId)) {
		throw codedError("invalid_session_path", "Invalid session path");
	}
	if (owner.backend.kind === "direct_api") {
		const stem = parseDirectJournalId(nativeId);
		if (!stem || stem === "." || stem === ".." || !VALID_JOURNAL_STEM_RE.test(stem)) {
			throw codedError("invalid_session_path", "Invalid Direct API journal id");
		}
		return stem;
	}
	return cliJournalId(owner.backend.provider, nativeId);
}

/**
 * Verifies `<profileRoot>/agent-journals` is a real, non-symlink directory strictly contained inside
 * `profileRoot` (refusing macOS symlinks and Windows directory junctions pointing outside).
 * Returns `null` if the profile root or `agent-journals` directory does not exist yet.
 */
function verifyTrustedJournalsRoot(profileRoot: string): { realProfileRoot: string; realJournalsDir: string } | null {
	if (!isAbsolute(profileRoot)) {
		throw codedError("invalid_session_path", "Invalid profile root");
	}
	const resolvedProfile = resolve(profileRoot);
	let profileStat: ReturnType<typeof lstatSync>;
	try {
		profileStat = lstatSync(resolvedProfile);
	} catch (error) {
		if (errorCode(error) === "ENOENT") return null;
		throw error;
	}
	if (!profileStat.isDirectory()) {
		throw codedError("invalid_session_path", "Invalid profile root");
	}
	const realProfileRoot = normalizeDriveCase(realPathNative(resolvedProfile));
	const journalsPath = join(realProfileRoot, "agent-journals");
	let journalsStat: ReturnType<typeof lstatSync>;
	try {
		journalsStat = lstatSync(journalsPath);
	} catch (error) {
		if (errorCode(error) === "ENOENT") return null;
		throw error;
	}
	// Reject symlinks (macOS/POSIX) and NTFS junctions (Windows reports isSymbolicLink() === true).
	if (journalsStat.isSymbolicLink() || !journalsStat.isDirectory()) {
		throw codedError("invalid_session_path", "Journal root is not a real directory");
	}
	const realJournalsDir = normalizeDriveCase(realPathNative(journalsPath));
	if (
		realJournalsDir !== normalizeDriveCase(journalsPath) ||
		dirname(realJournalsDir) !== realProfileRoot ||
		basename(realJournalsDir) !== "agent-journals" ||
		!isStrictlyInsideRoot(realJournalsDir, realProfileRoot)
	) {
		throw codedError("invalid_session_path", "Journal root escapes profile root");
	}
	return { realProfileRoot, realJournalsDir };
}

/** Reads the first `\n`-terminated line from an already-open file descriptor (capped at `MAX_HEADER_LINE_BYTES`). */
function readFirstLineSync(fd: number): string | null {
	const buf = Buffer.allocUnsafe(MAX_HEADER_LINE_BYTES);
	let total = 0;
	while (total < buf.length) {
		const n = readSync(fd, buf, total, buf.length - total, total);
		if (n === 0) break;
		const newlineIdx = buf.indexOf(0x0a, total);
		if (newlineIdx !== -1 && newlineIdx < total + n) {
			return buf.subarray(0, newlineIdx).toString("utf8");
		}
		total += n;
	}
	if (total === 0) return null;
	if (total === buf.length) return null;
	return buf.subarray(0, total).toString("utf8");
}

/** Rust `u32` / `u64` as `serde_json` reads them from a JSON number: a non-negative integer within range. */
function isUnsignedInteger(value: unknown, max: number): value is number {
	return typeof value === "number" && Number.isSafeInteger(value) && value >= 0 && value <= max;
}

function isOptionalString(value: unknown): boolean {
	return value === undefined || value === null || typeof value === "string";
}

/**
 * Whether `header` deserializes as Rust's `JournalHeader` (`agent/journal.rs`): `version: u32` (a written journal is
 * at least version 1), `createdAtMs: u64`, the optional `cwd`/`model`/`systemPrompt` strings and the string-valued
 * `metadata` map. A first line Rust would refuse is no journal of Momo's, whatever its id says.
 */
function isRustJournalHeader(header: Record<string, unknown>): boolean {
	if (!isUnsignedInteger(header.version, 0xffff_ffff) || header.version < 1) return false;
	if (!isUnsignedInteger(header.createdAtMs, Number.MAX_SAFE_INTEGER)) return false;
	if (!isOptionalString(header.cwd) || !isOptionalString(header.model) || !isOptionalString(header.systemPrompt))
		return false;
	// Rust's `metadata` is a map with a default, not an `Option`: omitted reads, `null` is refused.
	const metadata = header.metadata;
	if (metadata === undefined) return true;
	if (typeof metadata !== "object" || metadata === null || Array.isArray(metadata)) return false;
	return Object.values(metadata).every(value => typeof value === "string");
}

/**
 * Validates that the open journal file's first line is a complete Rust `JournalEntry::Header` (`agent/journal.rs`)
 * whose `journalId` equals `expectedStem` and whose `backend` matches `expectedBackend`, returning the parsed header.
 */
function readVerifiedJournalHeader(
	fd: number,
	expectedStem: string,
	expectedBackend: Exclude<IpcAgentBackendId, { kind: "omp" }>,
): Record<string, unknown> | null {
	const line = readFirstLineSync(fd);
	if (!line) return null;
	let parsed: unknown;
	try {
		parsed = JSON.parse(line);
	} catch {
		return null;
	}
	if (!parsed || typeof parsed !== "object") return null;
	const header = parsed as Record<string, unknown>;
	if (header.type !== "header" || header.journalId !== expectedStem) return null;
	if (!isRustJournalHeader(header)) return null;
	const headerBackend = parseIpcAgentBackendId(header.backend);
	return headerBackend && ipcBackendsEqual(headerBackend, expectedBackend) ? header : null;
}

/**
 * Verifies and unlinks one journal file inside `realJournalsDir` under full B1+B2 invariants.
 * Returns the verified `JournalHeader` when the file existed and was unlinked, or `null` when absent (`ENOENT`).
 */
function unlinkVerifiedJournalFile(
	profileRoot: string,
	realJournalsDir: string,
	stem: string,
	expectedBackend: Exclude<IpcAgentBackendId, { kind: "omp" }>,
): Record<string, unknown> | null {
	const candidate = join(realJournalsDir, `${stem}.jsonl`);
	const verified = resolveSessionPathWithinRoot(candidate, realJournalsDir);
	if (!verified || verified.sessionPath !== candidate) {
		throw codedError("invalid_session_path", "Invalid session path");
	}

	let preStat: ReturnType<typeof lstatSync>;
	try {
		preStat = lstatSync(candidate);
	} catch (error) {
		if (errorCode(error) === "ENOENT") return null;
		throw error;
	}
	if (preStat.isSymbolicLink() || !preStat.isFile()) {
		throw codedError("invalid_session_path", "Invalid session path");
	}

	const noFollowFlag = typeof constants.O_NOFOLLOW === "number" ? constants.O_NOFOLLOW : 0;
	let fd: number;
	try {
		fd = openSync(candidate, constants.O_RDONLY | noFollowFlag);
	} catch (error) {
		const code = errorCode(error);
		if (code === "ENOENT") return null;
		if (code === "ELOOP") throw codedError("invalid_session_path", "Invalid session path");
		throw error;
	}
	let header: Record<string, unknown> | null = null;
	try {
		const fdStat = fstatSync(fd);
		if (!fdStat.isFile() || fdStat.dev !== preStat.dev || fdStat.ino !== preStat.ino) {
			throw codedError("invalid_session_path", "Invalid session path");
		}
		header = readVerifiedJournalHeader(fd, stem, expectedBackend);
		if (!header) {
			throw codedError("invalid_session_path", "Journal header does not match target session");
		}
	} finally {
		closeSync(fd);
	}

	// Re-verify root boundary and target file identity synchronously immediately before unlinkSync
	// to close the check-to-unlink gap against symlink/junction swaps on both macOS and Windows.
	const postRoots = verifyTrustedJournalsRoot(profileRoot);
	if (!postRoots || postRoots.realJournalsDir !== realJournalsDir) {
		throw codedError("invalid_session_path", "Journal root changed before unlink");
	}
	let postStat: ReturnType<typeof lstatSync>;
	try {
		postStat = lstatSync(candidate);
	} catch (error) {
		if (errorCode(error) === "ENOENT") return null;
		throw error;
	}
	if (
		postStat.isSymbolicLink() ||
		!postStat.isFile() ||
		postStat.dev !== preStat.dev ||
		postStat.ino !== preStat.ino
	) {
		throw codedError("invalid_session_path", "Journal file changed before unlink");
	}
	try {
		unlinkSync(candidate);
	} catch (error) {
		if (errorCode(error) !== "ENOENT") throw error;
	}
	return header;
}

/**
 * Deletes the verified Momo journal file for a Provider CLI or Direct API session inside
 * `<profileRoot>/agent-journals/`, along with any leftover provisional `previousPendingId` journal
 * that promoted into it.
 * - Refuses immediately if `(backend, resumeHandle)` cannot uniquely identify the session.
 * - Refuses immediately if `agent-journals` is a symlink/junction or escapes `profileRoot`.
 * - Missing journal files (e.g. a session that never flushed a journal yet) succeed cleanly.
 * - Refuses if the file on disk is a symlink, non-regular file, or has a missing/mismatched `JournalHeader`.
 */
export async function deleteNativeSessionJournalDetailed(
	nativeId: string,
	target: NativeSessionDeleteTarget | undefined,
	profileRoot: string,
): Promise<DeletedNativeJournal> {
	const owner = parseNativeSessionOwner(nativeId, target);
	if (!owner) {
		throw codedError("invalid_session_path", "Cannot verify native session owner");
	}
	const stem = nativeJournalStem(owner);
	const journalRef = `momo-journal:${canonicalBackendName(owner.backend)}:${stem}`;
	const roots = verifyTrustedJournalsRoot(profileRoot);
	if (!roots) return { journalRef };

	const header = unlinkVerifiedJournalFile(profileRoot, roots.realJournalsDir, stem, owner.backend);
	const metadata =
		header && typeof header.metadata === "object" && header.metadata !== null && !Array.isArray(header.metadata)
			? (header.metadata as Record<string, unknown>)
			: undefined;
	const pendingId =
		owner.backend.kind === "provider_cli" &&
		typeof metadata?.previousPendingId === "string" &&
		metadata.previousPendingId.startsWith("momo-pending-") &&
		isNativeSessionId(metadata.previousPendingId)
			? metadata.previousPendingId
			: undefined;
	if (pendingId && owner.backend.kind === "provider_cli") {
		const pendingStem = cliJournalId(owner.backend.provider, pendingId);
		if (pendingStem !== stem) {
			const pendingJournalRef = `momo-journal:${canonicalBackendName(owner.backend)}:${pendingStem}`;
			try {
				unlinkVerifiedJournalFile(profileRoot, roots.realJournalsDir, pendingStem, owner.backend);
			} catch {
				// Best effort on a corrupted secondary pending file; the primary journal is already gone.
			}
			return { journalRef, pendingNativeId: pendingId, pendingJournalRef };
		}
	}
	return { journalRef };
}

/**
 * Deletes the verified Momo journal file (and any leftover `previousPendingId` journal) for a Provider CLI
 * or Direct API session inside `<profileRoot>/agent-journals/`.
 */
export async function deleteNativeSessionJournal(
	nativeId: string,
	target: NativeSessionDeleteTarget | undefined,
	profileRoot: string,
): Promise<void> {
	await deleteNativeSessionJournalDetailed(nativeId, target, profileRoot);
}
