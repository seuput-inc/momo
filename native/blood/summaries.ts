import { isUnsavedSession, unsavedSessionKey } from "../../src/shared/session-summary";
import type { Compare } from "./verify";

export function verifySummaries(compare: Compare) {
	const ids = ["", "a", "tab", "tab:", "a:b", "탭", "🍑", "\u0000", "/tmp/tab:x", "C:\\tabs"];
	const paths = ["", "tab:", "TAB:", " tab:", "tab", "x:", "/"].flatMap(prefix => ids.map(id => prefix + id));
	compare("summary_key", paths, path => ({
		key: unsavedSessionKey(path),
		unsaved: isUnsavedSession({ sessionPath: path }),
	}));
}
