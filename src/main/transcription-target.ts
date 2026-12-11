/**
 * Where this computer transcribes a dictation take (contract `src/shared/transcription-target.ts`). The core owns the
 * choice and the service's API key (`native/momo/crates/core/src/transcription_target.rs`: Settings' channel
 * `transcription-target:command`, the key in its secret vault); main only routes a take there. `external()` asks the
 * core whether a take goes to the service (`transcription.target`) and `transcribe()` hands it the take
 * (`transcription.take`), which reads the key, makes the HTTP request under a deadline and ends at once on a cancel
 * (the core's `{"cancel": id}` frame). The key never passes through main, except once below.
 *
 * Before #403 main kept the key in `<userData>/transcription-target/openai-compatible.bin`, encrypted by Electron
 * `safeStorage` (`secret-files.ts`), which the core cannot open. A take that finds only that file is answered
 * `transcription_legacy_key`: main decrypts it once and hands it to the core (`transcription.adoptLegacyKey`), which
 * keeps it in its vault and deletes the old file; the take is then sent again. A file that no longer decrypts is
 * dropped and the person is asked to enter the key again; one the keystore would ask for is left for a later take.
 *
 * The local default sends nothing anywhere: `external()` is false unless the person chose the service (or the core
 * cannot be asked), and the local handlers (`local/misc.ts`) then leave every dictation command to the bridge.
 */
import { join } from "node:path";
import { transcribeDeadlineMs } from "../../resources/gui-bridge/stt-language-core";
import { TRANSCRIPTION_FAILURE_CODES } from "../shared/transcription-target";
import { type SecretBox, SecretFiles, SecretReadError } from "./secret-files";

/** Electron's file of the key before #403 (`<userData>/transcription-target/openai-compatible.bin`). */
const LEGACY_DIR = "transcription-target";
const LEGACY_ID = "openai-compatible";
/** The core's answer to a take whose key is still only in that file. */
const LEGACY_KEY = "transcription_legacy_key";
/** A 16 kHz mono PCM16 WAV holds this many bytes per second of audio. */
const WAV_BYTES_PER_SECOND = 32_000;
/** The take the core may still be sending: its deadline, plus the hop. */
const CORE_MARGIN_MS = 5_000;
/** How long main waits for the core's answer to a question that reads one small file. */
const ASK_MS = 10_000;
/** Cancels kept for takes that have not reached main yet (a cancel can overtake its take on a paired page). */
const EARLY_CANCELS = 32;

/** One core call as main makes it (`core().call(method, params, options).result`). */
export type TranscriptionCore = (
	method: "transcription.target" | "transcription.take" | "transcription.adoptLegacyKey",
	params: Record<string, unknown>,
	options: { timeoutMs: number; bin?: Uint8Array; signal?: AbortSignal },
) => Promise<unknown>;

export interface TranscriptionTargetsOptions {
	/** `<userData>`. */
	dir: string;
	/** The OS keystore, only to read the key Electron kept before #403. */
	box: SecretBox;
	core: TranscriptionCore;
	/** The app's proxy preference (`proxyUrl`), which carries every request to a service that is not on this computer. */
	proxyPref?: () => unknown;
}

/** A failure the composer tells apart by `code` (`TRANSCRIPTION_FAILURE_CODES`); `message` never holds the key. */
export class TranscriptionError extends Error {
	constructor(
		message: string,
		readonly code: string,
	) {
		super(message);
		this.name = "TranscriptionError";
	}
}

function codeOf(error: unknown): string | undefined {
	const code = (error as { code?: unknown } | null)?.code;
	return typeof code === "string" ? code : undefined;
}

export class TranscriptionTargets {
	readonly #options: TranscriptionTargetsOptions;
	/** Takes in flight by request id, and the ids cancelled before their take reached main. */
	readonly #inFlight = new Map<string, AbortController>();
	readonly #cancelled = new Set<string>();

	constructor(options: TranscriptionTargetsOptions) {
		this.#options = options;
	}

	/** Whether a take goes to the person's service now; false (this computer) when the core cannot say. */
	async external(): Promise<boolean> {
		try {
			const answer = (await this.#options.core(
				"transcription.target",
				{ userData: this.#options.dir },
				{ timeoutMs: ASK_MS },
			)) as { external?: unknown } | null;
			return answer?.external === true;
		} catch {
			return false;
		}
	}

	/**
	 * Sends one take (a 16 kHz mono PCM16 WAV) to the service and answers its words. `requestId` lets a cancel reach
	 * it: a cancelled take answers `transcription_cancelled`, even when the service's words arrive after the cancel.
	 */
	async transcribe(audio: Uint8Array, mimeType: string, requestId?: string): Promise<{ text: string }> {
		const id = requestId || crypto.randomUUID();
		if (this.#cancelled.delete(id)) throw this.#cancelledError();
		const timeoutMs = transcribeDeadlineMs(audio.length / WAV_BYTES_PER_SECOND);
		const abort = new AbortController();
		this.#inFlight.set(id, abort);
		try {
			let moved = false;
			for (;;) {
				try {
					const result = (await this.#options.core(
						"transcription.take",
						{
							userData: this.#options.dir,
							id,
							mimeType: mimeType || "audio/wav",
							timeoutMs,
							proxyPref: this.#options.proxyPref?.() ?? null,
						},
						{ timeoutMs: timeoutMs + CORE_MARGIN_MS, bin: audio, signal: abort.signal },
					)) as { text?: unknown } | null;
					// Words that came after the cancel never land.
					if (abort.signal.aborted) throw this.#cancelledError();
					return { text: typeof result?.text === "string" ? result.text : "" };
				} catch (error) {
					if (abort.signal.aborted) throw this.#cancelledError();
					if (codeOf(error) !== LEGACY_KEY || moved) throw error;
					moved = true;
					await this.#adoptLegacyKey();
					if (abort.signal.aborted) throw this.#cancelledError();
				}
			}
		} finally {
			this.#inFlight.delete(id);
		}
	}

	/** Cancels the take `requestId` names: its request ends at once and its words never land. */
	cancel(requestId: string): { cancelled: boolean } {
		if (!requestId) return { cancelled: false };
		const running = this.#inFlight.get(requestId);
		if (running) {
			running.abort();
			return { cancelled: true };
		}
		// Kept for a take still on its way (the oldest go first): it is refused when it comes.
		this.#cancelled.add(requestId);
		while (this.#cancelled.size > EARLY_CANCELS) {
			const oldest = this.#cancelled.values().next().value;
			if (oldest === undefined) break;
			this.#cancelled.delete(oldest);
		}
		return { cancelled: false };
	}

	/** The one-time move of the key Electron's `safeStorage` kept into the core's vault (see the module docs). */
	async #adoptLegacyKey(): Promise<void> {
		const secrets = new SecretFiles({
			dir: join(this.#options.dir, LEGACY_DIR),
			box: this.#options.box,
			ids: () => [LEGACY_ID],
			rememberSaved: false,
		});
		let apiKey: string | null = null;
		let unreadable = false;
		try {
			apiKey = secrets.read(LEGACY_ID);
		} catch (error) {
			if (!(error instanceof SecretReadError)) throw error;
			// The keystore would ask this run: the file stays for a run that can open it.
			if (error.reason === "blocked") throw this.#reenter();
			unreadable = error.reason === "unreadable";
		}
		await this.#options.core(
			"transcription.adoptLegacyKey",
			{ userData: this.#options.dir, apiKey },
			{ timeoutMs: ASK_MS },
		);
		if (unreadable) throw this.#reenter();
	}

	#reenter(): TranscriptionError {
		return new TranscriptionError(
			"The transcription service's API key cannot be read on this computer; enter it again in Settings › Dictation",
			TRANSCRIPTION_FAILURE_CODES.auth,
		);
	}

	#cancelledError(): TranscriptionError {
		return new TranscriptionError("The transcription was cancelled", TRANSCRIPTION_FAILURE_CODES.cancelled);
	}
}

let current: TranscriptionTargets | null = null;

/** Set once at startup (index.ts); the local dictation handlers read it per take. */
export function setTranscriptionTargets(targets: TranscriptionTargets | null): void {
	current = targets;
}

export function transcriptionTargets(): TranscriptionTargets | null {
	return current;
}
