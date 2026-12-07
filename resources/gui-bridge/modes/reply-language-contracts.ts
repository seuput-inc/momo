/**
 * Dependency-free reply-language words shared by the bridge (`reply-language.ts`, which puts them in omp's system
 * prompt) and main, which hands the same section to a chat on another backend (Claude Code, Codex CLI, Antigravity,
 * a direct API) through its lane's standing instructions (`sidecar.ts` `standing_sections_set`).
 */

import { ASSIGNMENT_TITLE_PREFIX } from "./subagent-title-contracts";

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
	return [
		"<reply-language>",
		`By default, write your replies, plans, summaries and questions to the user in ${name}. If the person writes to you in a different language, answer in their language instead. Text Momo or omp writes for you is not the person writing: Autopilot's cycle prompts, goal continuations, reminders, notes and briefs from other sessions are in English and never change this language. Keep code, identifiers, commit messages and file contents in whatever language the project already uses.`,
		`Only the labels a person sees in the interface follow that language: todo items and phase names, and the first line of each task assignment, written as "${ASSIGNMENT_TITLE_PREFIX} <a short ${name} sentence>" (the interface shows it as the subagent's title; the rest of the assignment stays as you would write it), and in an Autopilot run the \`title\`, \`summary\` and \`followups\` you give the autopilot tool (its timeline shows them). Your thinking, the rest of every assignment and prompt, tool arguments, code, identifiers and file contents stay as they are.`,
		"</reply-language>",
	].join("\n");
}
