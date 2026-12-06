/**
 * Optional GitHub token for the update check. The release repo is public, so
 * updates work with none; a token only raises GitHub's rate limit (60 an hour
 * anonymous) and keeps updates working if the repo is private again. The app
 * never bundles a token. Precedence:
 *   1. GH_TOKEN / GITHUB_TOKEN (launch env, then the login shell's exports);
 *   2. `gh auth token` (the GitHub CLI's login);
 *   3. a token pasted in Settings › Updates, encrypted at rest with safeStorage.
 *
 * On macOS any safeStorage call — `isEncryptionAvailable()` included — opens
 * the "momo Safe Storage" keychain item, and because builds without an
 * Apple Team ID bind keychain access to each build's cdhash, macOS asks for
 * the login password again after every update (and blocks the main process while it waits). So the
 * keychain is touched only when a stored token actually exists, or when the
 * user saves one.
 *
 * Under the shell the keychain is read with user interaction disabled: a read that would ask answers
 * `KEYCHAIN_WOULD_ASK`, and nothing touches the keychain again that run. A stored token that cannot be read for that
 * reason is dropped (its file removed, a marker left that Settings › Updates shows), so the env and `gh` sources apply;
 * saving a new one fails with the same reason.
 */

import { safeStorage } from "electron";
import { codedError } from "../shared/ipc-error-codes";
import type { UpdateAuthInfo } from "../shared/ipc-types";
import { KEYCHAIN_WOULD_ASK } from "../shared/keychain";
import { writeRuntimeLog } from "./runtime-log";
import { safeStorageUnavailableReason, updateHost } from "./shell-host/shell-calls";
import { scrubUpdateText } from "./update-redaction";

/** The last read of the saved token failed (shown in Settings › Updates; the ciphertext stays as it is). */
let storedUnreadable = false;

function noteStoredTokenFailure(phase: "file" | "key" | "decrypt", reason: string): void {
	storedUnreadable = true;
	writeRuntimeLog({
		source: "app-update",
		message: "The saved update token could not be read",
		details: { event: "stored-token-read", phase, reason: scrubUpdateText(reason) },
	});
}

export async function storedToken(): Promise<string | undefined> {
	let encrypted: Buffer | null;
	try {
		encrypted = await updateHost().readUpdateTokenCiphertext();
		if (encrypted === null) {
			storedUnreadable = false;
			return undefined;
		}
	} catch (error) {
		const code: unknown = typeof error === "object" && error !== null ? Reflect.get(error, "code") : undefined;
		noteStoredTokenFailure("file", typeof code === "string" ? code : "unknown");
		return undefined;
	}
	let phase: "key" | "decrypt" = "key";
	try {
		if (safeStorage.isEncryptionAvailable()) {
			phase = "decrypt";
			const token = safeStorage.decryptString(encrypted);
			storedUnreadable = false;
			return token;
		}
		const reason = safeStorageUnavailableReason();
		if (reason !== KEYCHAIN_WOULD_ASK) {
			noteStoredTokenFailure("key", reason ?? "unavailable");
			return undefined;
		}
	} catch {
		noteStoredTokenFailure(phase, phase === "decrypt" ? "ciphertext-rejected" : "keychain-operation-failed");
		return undefined;
	}
	try {
		await updateHost().dropUpdateTokenFile();
	} catch {
		noteStoredTokenFailure("key", "keychain-operation-failed");
		return undefined;
	}
	writeRuntimeLog({
		source: "app-update",
		message: `The saved update token was removed: it cannot be read on this computer (${KEYCHAIN_WOULD_ASK}); GH_TOKEN, GITHUB_TOKEN and the gh login still apply`,
	});
	return undefined;
}

export async function updateAuthInfo(source: UpdateAuthInfo["source"]): Promise<UpdateAuthInfo> {
	// After the resolve: a token it just dropped is no longer stored, and says why.
	const file = await updateHost().updateTokenFileStatus();
	return {
		...file,
		source,
		// macOS/Windows always have an OS keystore; probing it would prompt (see top).
		canStore: process.platform !== "linux" || safeStorage.isEncryptionAvailable(),
		unreadable: file.hasStoredToken && storedUnreadable,
	};
}

export async function storeUpdateToken(token: string): Promise<void> {
	if (!safeStorage.isEncryptionAvailable()) {
		if (safeStorageUnavailableReason() === KEYCHAIN_WOULD_ASK)
			throw codedError("keychain_would_ask", "macOS would ask for the login password to open the keychain");
		throw codedError("safe_storage_unavailable", "safeStorage encryption is unavailable");
	}
	await updateHost().saveUpdateTokenCiphertext(safeStorage.encryptString(token));
	storedUnreadable = false;
}

export async function clearUpdateToken(): Promise<void> {
	await updateHost().clearUpdateTokenFiles();
	storedUnreadable = false;
}
