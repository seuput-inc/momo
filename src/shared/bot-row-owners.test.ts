import { expect, it } from "vitest";
import { botFolderOf, botRowOwners } from "./bot-row-owners";

it.each([
	["/u", "/u/code/app", "/u/managed", "/"],
	["C:\\Users\\Ada", "C:\\Users\\Ada\\code\\app", "C:\\Users\\Ada\\managed", "\\"],
])("custom bot folders only own their exact cwd on %s", (home, custom, root, sep) => {
	const managed = `${root}${sep}momo`;
	const bots = [home, custom, managed].map(folder => ({ folder, home: null, sessions: [] }));
	const owners = botRowOwners(bots);
	const owner = (cwd: string) => botFolderOf(owners, { cwd, path: "" }, root);
	expect(owner(`${custom}${sep}web`)).toBeUndefined();
	expect(owner(custom)).toBe(custom);
	expect(owner([managed, "..", "..", "code", "app", "web"].join(sep))).toBeUndefined();
	expect(owner(`${managed}${sep}web`)).toBe(managed);
	expect(owner(`${root}${sep}deleted`)).toBeUndefined();
});

it.each([
	["C:\\Chats\\A.jsonl", "c:/chats/a.jsonl"],
	["/private/tmp/A.jsonl", "/tmp/A.jsonl"],
])("owns an indexed project file only for a confirmed host replacement of %s (d4 #881)", (prior, path) => {
	const bot = {
		folder: "/bots/ada",
		home: "thread_home",
		sessions: ["thread_B"],
		sessionAliases: { [prior]: "thread_B" },
	};
	const row = { cwd: "/project", path };
	expect(botFolderOf(botRowOwners([bot]), row)).toBe(bot.folder);
	expect(botFolderOf(botRowOwners([{ ...bot, sessions: ["thread_b"] }]), row)).toBeUndefined();
	expect(botFolderOf(botRowOwners([{ ...bot, sessionAliases: undefined }]), row)).toBeUndefined();
});
