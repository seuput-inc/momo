import { matchesSessionOperators, splitSessionQuery } from "../../src/renderer/lib/session-search";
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

	const folders = [
		"",
		"/",
		"/code/Acme/App/",
		"C:\\Dev\\Acme\\App",
		"//work///한글/도구",
		"App",
		"/Top/App Src",
		"🚀/z",
	];
	const files = ["", "/s/A.jsonl", "C:\\logs\\App", "/한글/도구.jsonl"];
	const filters = folders.flatMap(cwd =>
		files.flatMap(path =>
			[null, "", "Acme/Tool", "한글"].flatMap(project =>
				[
					"",
					"repo:Acme",
					"repo:app repo:acme",
					"repo:code",
					"repo:acme/app",
					"repo:한글",
					"repo:🚀",
					"path:app",
					"path:app path:logs",
					"path:jsonl repo:tool",
					"path:한글",
					"path:'src /s'",
					"path:acme repo:tool",
				].map(raw => ({ scope: { cwd, path, project }, query: splitSessionQuery(raw) })),
			),
		),
	);
	compare("finder_filter", filters, ({ scope, query }) => {
		const project = scope.project;
		return matchesSessionOperators(scope, query, project === null ? undefined : () => project);
	});
}
