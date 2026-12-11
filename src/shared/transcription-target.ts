/**
 * Where a dictation take is transcribed (Settings › Agent behavior › Dictation): on this computer by stock's speech
 * model (the default, nothing leaves the computer), or by an OpenAI-compatible service the person set up (a base URL, a
 * model and an optional API key). The core keeps the choice (`crates/core/src/transcription_target.rs`): the service in
 * `<userData>/transcription-target.json`, its API key in the core's secret vault. A key goes one way: typed
 * in Settings, sent to the core once, never read back by a window, an agent or a log. Each computer keeps its own (a paired
 * host's tab is transcribed where its omp runs, by that host's choice).
 *
 * The endpoint rules are Orca's (`src/shared/speech/openai-compatible-endpoint.ts`, MIT, commit d75eb51c).
 */

export const TRANSCRIPTION_TARGET_COMMAND = "transcription-target:command";
/** Its row in Settings › Agent behavior (a failure's "Open Settings" goes there). */
export const TRANSCRIPTION_TARGET_ROW_ID = "setting-gui-transcriptionTarget";

/** `local`: stock's own speech model on this computer (the default). */
export type TranscriptionTargetKind = "local" | "openai-compatible";

export interface TranscriptionProvider {
	/** As the person typed it (normalized only when it is sent). */
	baseUrl: string;
	model: string;
	/** A key is stored (it is never sent back). */
	hasApiKey: boolean;
	/** The stored key cannot be read this run without the keystore asking: enter it again. `hasApiKey` is false then. */
	needsReentry: boolean;
}

export interface TranscriptionTargetState {
	/** Where a take goes now. `openai-compatible` only while `provider` is set up. */
	active: TranscriptionTargetKind;
	/** The service set up, kept while `local` is chosen; null when none. */
	provider: TranscriptionProvider | null;
}

export interface TranscriptionProviderDraft {
	baseUrl: string;
	model: string;
	/**
	 * A new key; empty keeps the stored one only when the endpoint stays the same (a key never follows the address to
	 * another server), and `clearApiKey` drops it.
	 */
	apiKey?: string;
	clearApiKey?: boolean;
}

export type TranscriptionTargetRequest =
	| { action: "get" }
	/** Save the service and transcribe with it from now on. */
	| { action: "save"; provider: TranscriptionProviderDraft }
	/** Switch between the computer and the saved service (`openai-compatible` needs one). */
	| { action: "use"; target: TranscriptionTargetKind }
	/** Forget the service and its key; takes are transcribed on this computer again. */
	| { action: "remove" };

export interface TranscriptionTargetApi {
	command(request: TranscriptionTargetRequest): Promise<TranscriptionTargetState>;
}

/**
 * The failure codes of a take sent to the service (`transcription_*`, the core's `transcription.rs`); the composer
 * turns each into its own sentence and next step.
 */
export const TRANSCRIPTION_FAILURE_CODES = {
	auth: "transcription_auth",
	rateLimited: "transcription_rate_limited",
	unavailable: "transcription_unavailable",
	network: "transcription_network",
	timeout: "transcription_timeout",
	malformed: "transcription_malformed",
	empty: "transcription_empty",
	refused: "transcription_refused",
	cancelled: "transcription_cancelled",
	notSetUp: "transcription_not_set_up",
} as const;

const TRANSCRIPTION_PATH = "/audio/transcriptions";

/**
 * The service's transcription URL from a base like `https://api.groq.com/openai/v1` or the full URL; throws in words
 * the settings row shows.
 */
export function openAiCompatibleTranscriptionUrl(baseUrl: string): string {
	let url: URL;
	try {
		url = new URL(baseUrl.trim());
	} catch {
		throw new Error("Enter a full base URL, such as https://api.groq.com/openai/v1");
	}
	if (url.protocol !== "https:" && url.protocol !== "http:") {
		throw new Error("The base URL must start with https:// or http://");
	}
	// The key belongs in its own field: a URL's credentials would be echoed by errors and logs.
	if (url.username || url.password) {
		throw new Error("Put the key in the API Key field, not in the base URL");
	}
	// A linear scan: /\/+$/ backtracks quadratically on long slash runs, and this runs per keystroke.
	const pathname = url.pathname;
	let end = pathname.length;
	while (end > 0 && pathname[end - 1] === "/") end--;
	const path = pathname.slice(0, end);
	url.pathname = path.endsWith(TRANSCRIPTION_PATH) ? path : `${path}${TRANSCRIPTION_PATH}`;
	url.hash = "";
	return url.toString();
}

/** Why `baseUrl` cannot be used, or null. */
export function transcriptionUrlProblem(baseUrl: string): string | null {
	try {
		openAiCompatibleTranscriptionUrl(baseUrl);
		return null;
	} catch (error) {
		return error instanceof Error ? error.message : String(error);
	}
}

/** Whether a saved key may be reused: both base URLs reach the same valid endpoint. */
export function isSameOpenAiCompatibleEndpoint(savedBaseUrl: string, baseUrl: string): boolean {
	try {
		return openAiCompatibleTranscriptionUrl(savedBaseUrl) === openAiCompatibleTranscriptionUrl(baseUrl);
	} catch {
		return false;
	}
}
