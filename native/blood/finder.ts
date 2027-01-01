import { splitSessionQuery } from "../../src/renderer/lib/session-search";
import type { Compare } from "./verify";

export function verifyFinder(compare: Compare) {
	const pieces = [
		"",
		"repo:App",
		"REPO:",
		"PaTh:",
		"path:C:\\Dev",
		"repo:'Acme App'",
		'path:" A B "',
		"repo:'",
		"'two words'",
		"myrepo:x",
		"http://h/path:x",
		"모모",
		"Path:🚀",
		"repo:''",
		'"path:ab"',
		"path:src",
		"repo:한글",
		"foo",
	];
	const queries = pieces.flatMap(left =>
		pieces.flatMap(right => ["", " ", "\t", "\r\n", "　", "\ufeff"].map(gap => left + gap + right)),
	);
	compare("finder_query", queries, splitSessionQuery);
}
