import { inBotRoot } from "../../src/shared/bot-row-owners";
import type { Compare } from "./verify";

export function verifyOwners(compare: Compare) {
	const hosts = [true, false];
	const roots = [
		"",
		"/",
		"/tmp/.momo/bots",
		"/u/.momo/bots/",
		"C:\\Users\\A\\.momo\\bots",
		"//host/share/bots",
		"/custom",
	];
	const dirs = [
		...roots,
		"/private/tmp/.omp/bots",
		"/u/.omp/bots",
		"c:/users/a/.omp/bots",
		"\\\\host\\share\\bots",
	].flatMap(base => ["", "/", "/a", "/a/b", "/a/../b", "/..", "/..x", "x", "/한/./🌱"].map(tail => base + tail));
	const queries = hosts.flatMap(windows => roots.flatMap(root => dirs.map(cwd => ({ windows, root, cwd }))));
	compare("owner_root", queries, ({ windows, root, cwd }) => inBotRoot(cwd, root, { windows }));
}
