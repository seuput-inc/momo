/**
 * A bot's settings the agent tool (main) and the bot's Settings page (a lazy chunk of the page) both bound, kept apart
 * from `bots.ts` so the paired phone's first screen does not carry them. The core refuses past each
 * (`journal/bots.rs`, `service/work/bots.rs`).
 *
 * Dependency-free.
 */

/** Projects whose skills a bot's chats load, at most (`SKILL_PROJECTS_MAX` of the core). */
export const BOT_SKILL_PROJECTS_MAX = 20;
/** Host MCP servers a bot may be allowed, at most (`HOST_MCP_MAX` of the core's `journal/bots.rs`). */
export const BOT_HOST_MCP_MAX = 64;
/** A bot package file's name (`bot_package.rs` writes JSON): `<name>.momo-bot.json`. */
export const BOT_PACKAGE_SUFFIX = ".momo-bot.json";
