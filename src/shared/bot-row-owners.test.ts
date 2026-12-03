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
