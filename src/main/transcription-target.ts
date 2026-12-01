/**
 * Where this computer transcribes a dictation take (contract `src/shared/transcription-target.ts`). The choice and the
 * service live in `<userData>/transcription-target.json` (no key in it); the service's API key in
 * `<userData>/transcription-target/openai-compatible.bin`, encrypted by the OS keystore (`secret-files.ts`). The key is
 * decrypted only when a take is sent, kept in memory after its first use, and never returned, logged or put in an
 * error; it travels only on the private core request that sends the take (`transcription.send`, the core's
 * `transcription.rs`, which makes the HTTP request under a deadline; a cancel aborts that request, which the core's
 * `{"cancel": id}` frame ends at once).
 *
 * The local default sends nothing anywhere: `external()` is null unless the person chose the service, and the local
 * handlers (`local/misc.ts`) then leave every dictation command to the bridge, as before.
 */
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { transcribeDeadlineMs } from "../../resources/gui-bridge/stt-language-core";
import {
	isSameOpenAiCompatibleEndpoint,
	openAiCompatibleTranscriptionUrl,
	TRANSCRIPTION_FAILURE_CODES,
	type TranscriptionProviderDraft,
	type TranscriptionTargetKind,
	type TranscriptionTargetRequest,
	type TranscriptionTargetState,
	transcriptionUrlProblem,
} from "../shared/transcription-target";
import { writeFileAtomicSync } from "./atomic-file";
import { type SecretBox, SecretFiles, SecretReadError } from "./secret-files";

const FILE = "transcription-target.json";
const SECRET_ID = "openai-compatible";
const MODEL_MAX = 200;
const KEY_MAX = 4096;
/** A 16 kHz mono PCM16 WAV holds this many bytes per second of audio. */
const WAV_BYTES_PER_SECOND = 32_000;
/** The take the core may still be sending: its deadline, plus the hop. */
const CORE_MARGIN_MS = 5_000;
/** Cancels kept for takes that have not reached main yet (a cancel can overtake its take on a paired page). */
const EARLY_CANCELS = 32;

/** The core's `transcription.send`, as main calls it (`core().call(...).result`). */
export type TranscriptionCore = (
	params: Record<string, unknown>,
	options: { timeoutMs: number; bin: Uint8Array; signal: AbortSignal },
) => Promise<unknown>;

export interface TranscriptionTargetsOptions {
	/** `<userData>`. */
	dir: string;
	box: SecretBox;
	core: TranscriptionCore;
	/** The app's proxy preference (`proxyUrl`), which carries every request to a service that is not on this computer. */
	proxyPref?: () => unknown;
	rememberSaved?: boolean;
}

interface Stored {
	active: TranscriptionTargetKind;
	provider: { baseUrl: string; model: string } | null;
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

function parseStored(raw: unknown): Stored {
	const value = (typeof raw === "object" && raw !== null ? raw : {}) as Record<string, unknown>;
	const provider = (typeof value.provider === "object" && value.provider !== null ? value.provider : null) as Record<
		string,
		unknown
	> | null;
	const clean =
		provider && typeof provider.baseUrl === "string" && typeof provider.model === "string"
			? { baseUrl: provider.baseUrl, model: provider.model }
			: null;
	return { active: value.active === "openai-compatible" && clean ? "openai-compatible" : "local", provider: clean };
}

/** A header value the core can send: visible ASCII only, so a pasted line break never splits the request. */
function keyProblem(key: string): string | null {
	if (key.length > KEY_MAX) return "The API key is too long";
	return /^[\x21-\x7e]+$/.test(key) ? null : "The API key holds spaces or characters a request header cannot carry";
}

export class TranscriptionTargets {
	readonly #options: TranscriptionTargetsOptions;
	readonly #secrets: SecretFiles;
	#stored: Stored;
	/** Takes in flight by request id, and the ids cancelled before their take reached main. */
	readonly #inFlight = new Map<string, AbortController>();
	readonly #cancelled = new Set<string>();

	constructor(options: TranscriptionTargetsOptions) {
		this.#options = options;
		this.#stored = this.#load();
		this.#secrets = new SecretFiles({
			dir: join(options.dir, "transcription-target"),
			box: options.box,
			ids: () => (this.#stored.provider ? [SECRET_ID] : []),
			...(options.rememberSaved === false ? { rememberSaved: false } : {}),
		});
	}

	state(): TranscriptionTargetState {
		const provider = this.#stored.provider;
		if (!provider) return { active: "local", provider: null };
		const needsReentry = this.#secrets.needsReentry(SECRET_ID);
		return {
			active: this.#stored.active,
			provider: { ...provider, hasApiKey: !needsReentry && this.#secrets.has(SECRET_ID), needsReentry },
		};
	}

	command(request: unknown): TranscriptionTargetState {
		const value = (typeof request === "object" && request !== null ? request : {}) as Partial<
			Record<keyof TranscriptionTargetRequest | "provider" | "target", unknown>
		>;
		if (value.action === "get") return this.state();
		if (value.action === "save" && typeof value.provider === "object" && value.provider !== null)
			return this.save(value.provider as TranscriptionProviderDraft);
		if (value.action === "use" && (value.target === "local" || value.target === "openai-compatible"))
			return this.use(value.target);
		if (value.action === "remove") return this.remove();
		throw new Error("Invalid transcription target request");
	}

	/** Saves the service and makes it the target; a key stays only for the same endpoint (see the contract). */
	save(draft: TranscriptionProviderDraft): TranscriptionTargetState {
		const baseUrl = String(draft.baseUrl ?? "").trim();
		const model = String(draft.model ?? "").trim();
		const apiKey = typeof draft.apiKey === "string" ? draft.apiKey.trim() : "";
		const urlProblem = transcriptionUrlProblem(baseUrl);
		if (urlProblem) throw new Error(urlProblem);
		if (!model) throw new Error("Enter the model the service transcribes with");
		if (model.length > MODEL_MAX) throw new Error("The model name is too long");
		const problem = apiKey ? keyProblem(apiKey) : null;
		if (problem) throw new Error(problem);
		const previous = this.#stored.provider;
		if (apiKey) this.#secrets.save(SECRET_ID, apiKey);
		else if (draft.clearApiKey === true || !previous || !isSameOpenAiCompatibleEndpoint(previous.baseUrl, baseUrl))
			this.#secrets.remove(SECRET_ID);
		this.#stored = { active: "openai-compatible", provider: { baseUrl, model } };
		this.#write();
		return this.state();
	}

	use(target: TranscriptionTargetKind): TranscriptionTargetState {
		if (target === "openai-compatible" && !this.#stored.provider)
			throw new Error("Set up the transcription service first");
		this.#stored = { ...this.#stored, active: target };
		this.#write();
		return this.state();
	}

	remove(): TranscriptionTargetState {
		this.#secrets.remove(SECRET_ID);
		this.#stored = { active: "local", provider: null };
		this.#write();
		return this.state();
	}

	/** The service a take goes to now; null while takes stay on this computer (the default). */
	external(): { baseUrl: string; model: string } | null {
		return this.#stored.active === "openai-compatible" ? this.#stored.provider : null;
	}

	/**
	 * Sends one take (a 16 kHz mono PCM16 WAV) to the service and answers its words. `requestId` lets a cancel reach
	 * it: a cancelled take answers `transcription_cancelled`, even when the service's words arrive after the cancel.
	 */
	async transcribe(audio: Uint8Array, mimeType: string, requestId?: string): Promise<{ text: string }> {
		const provider = this.external();
		if (!provider)
			throw new TranscriptionError(
				"Choose a transcription service in Settings › Dictation",
				TRANSCRIPTION_FAILURE_CODES.notSetUp,
			);
		const id = requestId || crypto.randomUUID();
		if (this.#cancelled.delete(id)) throw this.#cancelledError();
		const authorization = this.#authorization();
		const timeoutMs = transcribeDeadlineMs(audio.length / WAV_BYTES_PER_SECOND);
		const abort = new AbortController();
		this.#inFlight.set(id, abort);
		try {
			const result = (await this.#options.core(
				{
					id,
					url: openAiCompatibleTranscriptionUrl(provider.baseUrl),
					model: provider.model,
					mimeType: mimeType || "audio/wav",
					...(authorization ? { authorization } : {}),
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
			throw error;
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

	#cancelledError(): TranscriptionError {
		return new TranscriptionError("The transcription was cancelled", TRANSCRIPTION_FAILURE_CODES.cancelled);
	}

	#authorization(): string | null {
		if (!this.#secrets.has(SECRET_ID)) return null;
		try {
			return `Bearer ${this.#secrets.read(SECRET_ID)}`;
		} catch (error) {
			if (error instanceof SecretReadError && error.reason === "missing") return null;
			throw new TranscriptionError(
				"The transcription service's API key cannot be read on this computer; enter it again in Settings › Dictation",
				TRANSCRIPTION_FAILURE_CODES.auth,
			);
		}
	}

	#load(): Stored {
		try {
			return parseStored(JSON.parse(readFileSync(join(this.#options.dir, FILE), "utf8")));
		} catch {
			return { active: "local", provider: null };
		}
	}

	#write(): void {
		writeFileAtomicSync(join(this.#options.dir, FILE), `${JSON.stringify(this.#stored, null, "\t")}\n`, {
			mode: 0o600,
		});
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
