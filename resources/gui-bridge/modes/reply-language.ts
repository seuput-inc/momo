/**
 * Reply language: the GUI resolves the user's setting (Settings › General;
 * default: the device language) and passes its English name in
 * `MOMO_REPLY_LANGUAGE` at spawn (src/shared/reply-language.ts), then
 * `reply_language_set` whenever the setting changes, so open sessions follow
 * from their next turn without a restart. Stock omp has no such setting, so
 * the public `before_agent_start` hook appends one soft instruction to the
 * system prompt, every prompt.
 *
 * - No language, off or English: the hook returns nothing, so the prompt stays
 *   byte-identical to stock and the provider prompt cache is untouched.
 * - Not `--append-system-prompt`: that collides with the user's launch profile
 *   flag and turns off omp's fork prompt-cache key.
 * - The value is module state, read by the hook on every prompt. Subagents
 *   rebind this extension (task executor `preloadedPreparedExtensions`), which
 *   re-runs `install` in the same process and module instance, so their
 *   sessions get the same, current line. Their "user" is the parent agent,
 *   whose language wins by the instruction's own rule; any question they
 *   surface to the person follows the setting.
 *
 * Session titles follow the same language (auto-title-engine.ts reads
 * {@link currentReplyLanguage} and hears {@link onReplyLanguageChange}). So do
 * the labels a person sees in the interface (the section's second line). Stock's
 * task tool has no `description` field and its tiny-model label of the
 * assignment (`generateTaskLabel`, task/label.ts, a module-constant prompt
 * nothing can extend) is always English, so the agent writes a `Title:` first
 * line (subagent-title-contracts.ts) that the GUI shows instead; thinking and
 * the rest of the assignment stay as written.
 *
 * No omp imports (not even types): the GUI's vitest installs it on a fake `pi`
 * (src/main/bridge-reply-language.test.ts).
 */

import { type PromptSectionHost, registerPromptSection } from "../prompt-sections";
import { isLanguageName, replyLanguageInstruction, steeredReplyLanguage } from "./reply-language-contracts";

export { replyLanguageInstruction, steeredReplyLanguage } from "./reply-language-contracts";

/** The slice of omp's ExtensionAPI this module needs. */
export type ReplyLanguageHost = PromptSectionHost;

/** The current language (see {@link steeredReplyLanguage}); undefined = none. */
let language = steeredReplyLanguage(process.env.MOMO_REPLY_LANGUAGE);
/** The instruction every hooked prompt gets; undefined = none. */
let instruction = replyLanguageInstruction(language);

type ReplyLanguageListener = () => void | Promise<void>;
const listeners = new Set<ReplyLanguageListener>();

/** The language Momo steers toward right now; undefined when off, unset or English. */
export function currentReplyLanguage(): string | undefined {
	return language;
}

/** `listener` runs after every `reply_language_set`; the method waits for it. */
export function onReplyLanguageChange(listener: ReplyLanguageListener): void {
	listeners.add(listener);
}

/** Called once per extension instance (main and every subagent rebinding) by index.ts. */
export function install(pi: ReplyLanguageHost): void {
	registerPromptSection(pi, "reply-language", () => instruction);
}

/**
 * `{language: string | null}`: the English language name, or null for none.
 * A non-language string (too long, control characters) is refused rather than
 * silently dropping the instruction.
 */
export function setReplyLanguage(params: unknown): { language: string | null } {
	const value = typeof params === "object" && params !== null && "language" in params ? params.language : undefined;
	if (value === null) {
		language = undefined;
		instruction = undefined;
		return { language: null };
	}
	if (typeof value !== "string") throw new Error("reply_language_set needs {language: string | null}");
	const name = value.trim();
	if (name && !isLanguageName(name)) throw new Error(`Not a language name: ${JSON.stringify(name.slice(0, 80))}`);
	language = steeredReplyLanguage(name);
	instruction = replyLanguageInstruction(language);
	return { language: name || null };
}

export const methods = {
	/** Main sends this to every live local sidecar when the setting changes, and on bridge connect. */
	reply_language_set: async (params: unknown) => {
		const result = setReplyLanguage(params);
		for (const listener of listeners) await listener();
		return result;
	},
};
