import { chatWorkspaces, isChatWorkspace, isDefaultBotFolder, managedBotRoots } from "../../src/shared/momo-paths";
import { isWindowsDrivePath, normalizeSessionPathKey } from "../../src/shared/session-path-match";
import type { Compare } from "./verify";
export function verifyFolders(compare: Compare) {
	const drives = ["A", "z", "1", "한", "🚀", "_", "", "AA"].flatMap(letter =>
		[":", ";"].flatMap(mark => ["/", "\\", "", "x", "//dir"].map(end => letter + mark + end)),
	);
	compare("drive_path", drives, isWindowsDrivePath);

	const homes = ["", "/한", "C:\\Home", "\\\\Host\\Share", "//Host", "/x\nz"];
	const roots = homes.flatMap(home =>
		["/", "\\"].flatMap(sep =>
			[".momo/bots", ".MOMO\\Bots", "momo/chats", "Momo\\CHATS", ".omp/bots", "other"].flatMap(name =>
				["", "/", "\\", "//"].map(end => home + sep + name + end),
			),
		),
	);
	compare("legacy_roots", roots, root => ({ bots: managedBotRoots(root), chats: chatWorkspaces(root) }));

	const folders = homes.flatMap(home =>
		["/.momo/bots", "\\.OMP\\Bots", "/.omp/bots", "/.momo//bots", "/momo/bots"].flatMap(root =>
			["", "/", "/한", "\\a\\", "/a/b", "/a//", "//a", "/🚀/"].map(end => home + root + end),
		),
	);
	compare("bot_folder", folders, isDefaultBotFolder);

	const paths = new Set<string>();
	for (const base of [
		"",
		"/",
		"//",
		"///",
		"/private/var",
		"/private/etc",
		"/private/tmp",
		"/private/tmp2",
		"C:",
		"C:/",
		"C:\\",
		"\\\\?\\C:\\",
		"\\\\?\\UNC\\HOST\\Share",
		"\\\\server",
		"//Server/Share",
		"wsl://Ubuntu",
		"rel",
	])
		for (const tail of ["", "/", "/./A//B", "/..", "/a/../b", "\\A\\.\\B", "//한/🚀", "/file", "/./"])
			paths.add(base + tail);
	compare(
		"session_path",
		[...paths].flatMap(path => [true, false].map(windows => ({ path, windows }))),
		q => normalizeSessionPathKey(q.path, { windows: q.windows }),
	);

	const checks = [];
	for (const home of ["/private/tmp", "/한", "C:\\User", "\\\\Host\\Share", "//Host/Share", "rel"])
		for (const workspace of [
			null,
			"",
			home + "/momo/chats",
			home + "/custom",
			home + "\\MOMO\\Chats\\",
			home + "/.omp/work",
		])
			for (const part of [
				"",
				"/momo/chats",
				"/momo/./chats/",
				"/.omp/work",
				"/.OMP/WORK",
				"/custom",
				"/custom/sub",
				"/momo/chats/../chats",
			])
				checks.push({ workspace, cwd: home + part, windows: process.platform === "win32" });
	checks.push(
		{ workspace: "/private/tmp/momo/chats", cwd: "/tmp/.omp/work", windows: process.platform === "win32" },
		{ workspace: "/momo/chats", cwd: "", windows: process.platform === "win32" },
	);
	compare("chat_workspace", checks, q => isChatWorkspace(q.cwd, q.workspace));
}
