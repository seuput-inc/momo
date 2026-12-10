/** Synchronous credential consumers use the shell's OSCrypt codec with the key resolved once for this run. */
import { spawnSync } from "node:child_process";
import type { SafeStorageFact, SafeStorageKey } from "../facts";

export interface SafeStorage {
	isEncryptionAvailable(): boolean;
	encryptString(plainText: string): Buffer;
	decryptString(encrypted: Buffer): string;
	getSelectedStorageBackend(): string;
	/**
	 * Why encryption is unavailable (the shell's own words, e.g. `keychain-would-ask`), null while it is available. Not
	 * in Electron: main reads it to tell "the keychain would ask" from "this system cannot encrypt". Settles the key
	 * like any other call (once: the answer is kept, a refused read is never repeated).
	 */
	getUnavailableReason(): string | null;
}

export type KeyFetcher = () => SafeStorageKey;

/** Keep the reason, never a subprocess's stdout or stderr (either can contain credentials). */
export function keychainFetcher(exe: string, userData: string): KeyFetcher {
	return () => {
		const { stdout, error, status, signal } = spawnSync(exe, ["--keychain-key", userData], {
			encoding: "utf8",
			timeout: 120_000,
			windowsHide: true,
			stdio: ["ignore", "pipe", "ignore"],
		});
		if (error || status !== 0) {
			const why = error
				? `code=${(error as NodeJS.ErrnoException).code}`
				: signal
					? `signal=${signal}`
					: `status=${status}`;
			return { unavailable: `the keychain key could not be read (${why})` };
		}
		try {
			const key = JSON.parse(stdout.trim().split("\n").at(-1) ?? "");
			if (key?.kind === "mac-v10" && typeof key.password === "string")
				return { kind: "mac-v10", password: key.password };
			if (typeof key?.unavailable === "string") return { unavailable: key.unavailable };
		} catch {
			// A malformed response can contain key material as well.
		}
		return { unavailable: "the shell answered the keychain request with something unreadable" };
	};
}

export function createSafeStorage(
	exe: string,
	fact: SafeStorageFact,
	options: { warn?: (message: string) => void; fetchKey?: KeyFetcher } = {},
): SafeStorage {
	let resolved: SafeStorageKey | undefined;
	function key(): SafeStorageKey {
		if (resolved) return resolved;
		resolved =
			"kind" in fact && fact.kind === "mac-v10-lazy"
				? (options.fetchKey?.() ?? { unavailable: "no keychain reader" })
				: fact;
		if ("kind" in resolved && resolved.kind === "win-v10") {
			const length = Buffer.from(resolved.key, "base64").length;
			if (length !== 32) resolved = { unavailable: `the OSCrypt key is ${length} bytes, not 32` };
		}
		if ("unavailable" in resolved) {
			const message = `safeStorage is unavailable: ${resolved.unavailable}`;
			if (options.warn) options.warn(message);
			else console.warn(`[shell-host] ${message}`);
		}
		return resolved;
	}
	function crypt(operation: "encrypt" | "decrypt", data: Buffer): Buffer {
		const material = key();
		if ("unavailable" in material) {
			throw new Error(
				`Error while ${operation}ing the text provided to safeStorage.${operation}String. Encryption is not available.`,
			);
		}
		if (operation === "decrypt" && !Buffer.isBuffer(data)) throw new TypeError("encrypted must be a Buffer");
		const encoded = material.kind === "win-v10" ? material.key : material.password;
		const result = spawnSync(exe, ["--safe-storage", material.kind, operation], {
			input: Buffer.concat([Buffer.from(`${encoded}\n`), data]),
			// A v10 result adds at most 31 bytes. Do not inherit Node's 1 MiB stdout limit.
			maxBuffer: data.length + 64,
			timeout: 4000,
			windowsHide: true,
			stdio: ["pipe", "pipe", "ignore"],
		});
		if (operation === "decrypt" && result.status === 2)
			throw new Error(
				"Error while decrypting the ciphertext provided to safeStorage.decryptString. Ciphertext does not appear to be encrypted.",
			);
		if (result.error || result.status !== 0)
			throw new Error(
				operation === "decrypt"
					? "Error while decrypting the ciphertext provided to safeStorage.decryptString. Decryption failed."
					: "safeStorage.encryptString: Encryption failed.",
			);
		return result.stdout;
	}
	return {
		isEncryptionAvailable: () => !("unavailable" in key()),
		encryptString(plainText) {
			if (typeof plainText !== "string") throw new TypeError("plainText must be a string");
			return crypt("encrypt", Buffer.from(plainText));
		},
		decryptString: encrypted => crypt("decrypt", encrypted).toString("utf8"),
		getUnavailableReason() {
			const result = key();
			return "unavailable" in result ? result.unavailable : null;
		},
		getSelectedStorageBackend: () =>
			"unavailable" in key() ? "unknown" : process.platform === "darwin" ? "keychain" : "dpapi",
	};
}
