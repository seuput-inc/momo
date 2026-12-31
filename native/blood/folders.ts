import { chatWorkspaces, isDefaultBotFolder, managedBotRoots } from "../../src/shared/momo-paths";
import { isWindowsDrivePath } from "../../src/shared/session-path-match";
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
}
