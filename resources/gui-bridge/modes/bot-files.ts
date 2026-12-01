/**
 * A bot's own files as its chat reads them (kept apart from bots.ts so the main process's tests reach it without the
 * omp-only modules that file imports).
 */
import { lstatSync, readFileSync } from "node:fs";
import { join } from "node:path";

/** The largest bot file a chat reads (the core's `SOUL_BYTES_MAX`, `sidecar/bot_rules.rs`). */
const BOT_FILE_MAX = 200_000;

/**
 * `name` in the bot's folder: a regular file of the folder itself, never one a link points at (what is outside the
 * bot's folder never reaches the provider), of at most `BOT_FILE_MAX` bytes; null when missing, a link, too big or
 * unreadable. The core reads a chat's files on another backend the same way (`BotRules::soul`).
 */
export function readBotFile(folder: string, name: string): string | null {
	try {
		const path = join(folder, name);
		const stat = lstatSync(path);
		if (!stat.isFile() || stat.size > BOT_FILE_MAX) return null;
		return readFileSync(path, "utf8");
	} catch {
		return null;
	}
}
