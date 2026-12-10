import { ipcBackendsEqual } from "../shared/account-channels";
import { parseIpcAgentBackendId } from "../shared/agent-backend-channels";
import { codedError } from "../shared/ipc-error-codes";
import type { IpcAgentBackendId } from "../shared/ipc-types";
import { isNativeSessionId, type NativeSessionDeleteTarget } from "../shared/native-session";
import { CoreError, core } from "./core/process";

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

/** The core owns journal identity, path checks and removal of a promoted session's pending journal. */
export async function deleteNativeSessionJournalDetailed(
	nativeId: string,
	target: NativeSessionDeleteTarget | undefined,
	profileRoot: string,
): Promise<DeletedNativeJournal> {
	try {
		return (
			await core().call<DeletedNativeJournal>("sessions.deleteNativeJournal", { nativeId, target, profileRoot })
		).result;
	} catch (error) {
		if (error instanceof CoreError && error.code === "invalid_session_path")
			throw codedError(error.code, error.message);
		throw error;
	}
}

export async function deleteNativeSessionJournal(
	nativeId: string,
	target: NativeSessionDeleteTarget | undefined,
	profileRoot: string,
): Promise<void> {
	await deleteNativeSessionJournalDetailed(nativeId, target, profileRoot);
}
