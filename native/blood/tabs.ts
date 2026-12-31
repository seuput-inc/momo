import { pageTabId } from "../../src/renderer/lib/page-tab-memory";
import type { Compare } from "./verify";

export function verifyTabs(compare: Compare) {
	const keys = [
		"",
		"device\0id",
		"한글",
		"🚀",
		"x/y?%#",
		"a:b",
		"e\u0301",
		...Array.from({ length: 128 }, (_, i) => String.fromCharCode(i)),
	];
	const pages = (["room", "bot"] as const).flatMap(kind => keys.map(key => ({ kind, key })));
	compare("page_id", pages, p => pageTabId(p.kind, p.key));
}
