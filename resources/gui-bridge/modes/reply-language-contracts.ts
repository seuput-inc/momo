/**
 * Dependency-free reply-language words for omp's system prompt (`reply-language.ts`). They are `person-sections.json`,
 * which the core also renders for a chat on another backend (Claude Code, Codex CLI, Antigravity, a direct API) as its
 * lane's standing instructions (`sidecar/person_rules.rs`).
 */

import SECTION from "./person-sections.json" with { type: "json" };

/** Longer than any `Intl.DisplayNames` language name; anything bigger is not one. */
const MAX_LANGUAGE_NAME = 64;

/** Could `name` (trimmed) be a language name: non-empty, short, no control characters. */
export function isLanguageName(name: string): boolean {
	return name.length > 0 && name.length <= MAX_LANGUAGE_NAME && !/\p{Cc}/u.test(name);
}

/** The language Momo steers toward; undefined for missing, malformed or English (stock's own language). */
export function steeredReplyLanguage(language: string | undefined): string | undefined {
	const name = language?.trim() ?? "";
	if (!isLanguageName(name) || name.toLowerCase() === "english") return undefined;
	return name;
}

/** The system-prompt line for `language`; undefined for missing, malformed or English. */
export function replyLanguageInstruction(language: string | undefined): string | undefined {
	const name = steeredReplyLanguage(language);
	if (!name) return undefined;
	return SECTION.replyLanguage.replaceAll("{language}", () => name);
}
