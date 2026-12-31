import { isWindowsDrivePath } from "../../src/shared/session-path-match";
import type { Compare } from "./verify";
export function verifyFolders(compare: Compare) {
	const drives = ["A", "z", "1", "한", "🚀", "_", "", "AA"].flatMap(letter =>
		[":", ";"].flatMap(mark => ["/", "\\", "", "x", "//dir"].map(end => letter + mark + end)),
	);
	compare("drive_path", drives, isWindowsDrivePath);
}
