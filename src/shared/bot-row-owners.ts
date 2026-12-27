/**
 * Which rows belong to a computer's bots, apart from the rest of the sidebar's row rules (`sidebar-rows.ts`): the bot
 * views on the phone's first screen (`bots/bot-view.ts`) read only this, so the row rules stay in the session list's
 * own chunk.
 */
import type { Bot } from "./bots";
import { managedBotRoots } from "./momo-paths";
import { isNativeSessionId } from "./native-session";
import { normalizeSessionPathKey, type SessionPathMatchOptions, sameSessionPath } from "./session-path-match";

export type BotChatRegistry = Partial<Pick<Bot, "home" | "chatHome" | "sessionAliases">> & {
	sessions?: readonly string[];
};

/** Use the host's registered spelling for files. Provider IDs are opaque. */
function listedPath(bot: BotChatRegistry, path: string, options?: SessionPathMatchOptions) {
	if (bot.home === path || bot.sessions?.includes(path)) return path;
	if (isNativeSessionId(path)) return;
	if (sameSessionPath(bot.home, path, options)) return bot.home ?? undefined;
	return bot.sessions?.find(candidate => sameSessionPath(candidate, path, options));
}

/** Only the host can identify a replacement before the tab changes. A current
 * chat always wins over an outdated alias, including on a switch back. */
export function replacementChat(
	bot: BotChatRegistry,
	path: string,
	options?: SessionPathMatchOptions,
): string | undefined {
	const aliases = bot.sessionAliases;
	if (!aliases) return;
	const key = Object.hasOwn(aliases, path)
		? path
		: isNativeSessionId(path)
			? undefined
			: Object.keys(aliases).find(candidate => sameSessionPath(candidate, path, options));
	if (!key || listedPath(bot, path, options)) return;
	const current = aliases[key];
	return current ? listedPath(bot, current, options) : undefined;
}

export function registeredBotPath(
	bot: BotChatRegistry,
	path: string,
	options?: SessionPathMatchOptions,
): string | undefined {
	return (
		listedPath(bot, path, options) ??
		replacementChat(bot, path, options) ??
		(sameSessionPath(bot.chatHome, path, options) ? bot.chatHome : undefined)
	);
}

/**
 * Keep Home and older bot records out of sidebar lists. Look for a registered file or view,
 * then a session working in a bot's folder. Paths compare by the host's spelling rules
 * (`normalizeSessionPathKey`), so a Windows host's `C:\…` and `c:/…` are one folder on every viewer.
 */
export interface BotRowOwners {
	/** Whether the owning registry names this session as Home. */
	isHome(path: string): boolean;
	/** The name of the bot whose Home this session is (its home chat reads `<name> Home chat`). */
	homeName(path: string): string | undefined;
	/** Each listed chat file's path key → its bot's folder. */
	chats: ReadonlyMap<string, string>;
	/** Replaced path key → the host's current registered ID. */
	replacements: ReadonlyMap<string, string>;
	/** Each bot folder's path key → the folder as the bot names it. */
	folders: ReadonlyMap<string, string>;
	options?: SessionPathMatchOptions;
}

export function botRowOwners(
	bots: readonly {
		id?: string;
		name?: string;
		folder: string;
		home: string | null;
		chatHome?: string;
		sessions: readonly string[];
		sessionAliases?: Bot["sessionAliases"];
	}[],
	options?: SessionPathMatchOptions,
): BotRowOwners {
	const homes = new Map<string, string>();
	const chats = new Map<string, string>();
	const replacements = new Map<string, string>();
	const folders = new Map<string, string>();
	const key = (path: string) => normalizeSessionPathKey(path, options);
	for (const bot of bots) {
		if (bot.home) homes.set(key(bot.home), bot.name ?? "");
		folders.set(key(bot.folder), bot.folder);
		for (const file of [bot.home, bot.chatHome, ...bot.sessions]) if (file) chats.set(key(file), bot.folder);
		// A stale file can still name an ordinary project as its cwd. Its owner and
		// the bot row must use the same confirmed replacement.
		for (const old of Object.keys(bot.sessionAliases ?? {})) {
			const current = replacementChat(bot, old, options);
			if (!current) continue;
			const id = key(old);
			replacements.set(id, current);
			if (!chats.has(id)) chats.set(id, bot.folder);
		}
	}
	return {
		isHome: path => homes.has(key(path)),
		homeName: path => homes.get(key(path)),
		chats,
		replacements,
		folders,
		...(options ? { options } : {}),
	};
}

/**
 * The managed bots folder `cwd` is in (its path key), of a computer whose bots root is `root`: the root itself, or
 * beside a canonical `~/.momo/bots` the legacy `~/.omp/bots` an older Momo made bots in (`managedBotRoots`).
 */
function botRootOf(cwd: string, root?: string, options?: SessionPathMatchOptions): string | undefined {
	if (!root || !cwd) return undefined;
	const path = normalizeSessionPathKey(cwd, options);
	return managedBotRoots(root)
		.map(each => normalizeSessionPathKey(each, options))
		.find(base => {
			const sep = base.startsWith("/") ? "/" : "\\";
			if (path === base) return true;
			const prefix = base.endsWith(sep) ? base : base + sep;
			// The viewer cannot resolve host symlinks. An unresolved parent is insufficient evidence of ownership.
			return path.startsWith(prefix) && !path.slice(prefix.length).split(sep).includes("..");
		});
}

export function inBotRoot(cwd: string, root?: string, options?: SessionPathMatchOptions): boolean {
	return botRootOf(cwd, root, options) !== undefined;
}

/** The bot folder a chat file a bot lists belongs to. */
export function botChatFolder(owners: BotRowOwners | undefined, path: string): string | undefined {
	return owners?.chats.size ? owners.chats.get(normalizeSessionPathKey(path, owners.options)) : undefined;
}

/** The bot folder a folder is, as the bot names it. */
export function botFolderNamed(owners: BotRowOwners | undefined, folder: string): string | undefined {
	return owners?.folders.size ? owners.folders.get(normalizeSessionPathKey(folder, owners.options)) : undefined;
}

/** The bot folder a row belongs to: its listed chat file's, else the bot folder it works in. */
export function botFolderOf(
	owners: BotRowOwners | undefined,
	session: { path: string; cwd: string; viewPath?: string },
	root?: string,
): string | undefined {
	const chat =
		botChatFolder(owners, session.path) ?? (session.viewPath ? botChatFolder(owners, session.viewPath) : undefined);
	if (chat || !owners?.folders.size) return chat;
	let cwd = normalizeSessionPathKey(session.cwd, owners.options);
	const boundary = botRootOf(cwd, root, owners.options)?.length ?? cwd.length;
	const separator = cwd.startsWith("/") ? "/" : "\\";
	while (cwd) {
		const folder = owners.folders.get(cwd);
		if (folder) return folder;
		const end = cwd.lastIndexOf(separator);
		if (end <= boundary) break;
		cwd = cwd.slice(0, end);
	}
	return undefined;
}

export function orphanBotRow(
	owners: BotRowOwners | undefined,
	row: { path: string; cwd: string },
	root?: string,
): boolean {
	return inBotRoot(row.cwd, root, owners?.options) && !botFolderOf(owners, row, root);
}
