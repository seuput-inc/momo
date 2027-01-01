import { isPathWithin } from "../../src/shared/session-path-match";
import type { Compare } from "./verify";

export function verifyScopes(compare: Compare) {
	const windows = process.platform === "win32";
	const roots = [
		"",
		"/",
		"/tmp/p",
		"/private/tmp/p",
		"/tmp/q",
		"/tmp/p/../q",
		"C:/",
		"C:\\P",
		"c:/q",
		"\\\\host\\share",
		"//host/share/p",
		"relative",
		"wsl://host/p",
		"x://path",
	];
	const paths = roots.flatMap(root =>
		["", "/", "/child", "/한/🌱", "/./a", "/../q", "/a/../../p", "/..x", "x", "\\child", "\\..\\q"].map(
			tail => root + tail,
		),
	);
	const pairs = roots.flatMap(root => paths.map(folder => ({ root, folder, windows })));
	compare("scope_within", pairs, ({ folder, root }) => isPathWithin(folder, root));
}
