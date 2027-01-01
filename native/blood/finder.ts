import {
	matchesSessionOperators,
	mergeContentMatches,
	partitionSessions,
	rankSessions,
	splitSessionQuery,
} from "../../src/renderer/lib/session-search";
import type { SessionInfo } from "../../src/shared/ipc-types";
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

	const sessions: SessionInfo[] = [
		"Login fix",
		"Log in fix",
		"login FIX",
		"Fix latency",
		"LF",
		"Local File",
		null,
		"한글 🐈",
	].map((title, i) => ({
		title,
		id: "r" + i,
		autoTitle: i === 3 ? "Login redirect" : undefined,
		firstMessage: i === 6 ? "login first" : "task",
		status: "complete",
		messageCount: 2,
		size: 10,
		path: "/s/" + i + ".jsonl",
		cwd: i % 2 ? "/Acme/App" : "C:\\Dev\\Tool",
		created: "2026-01-01",
		modified: new Date((i % 2) * 1000).toISOString(),
	}));
	const rosters = [sessions, [...sessions].reverse(), sessions.slice(2, 6), []];
	const label = (s: SessionInfo) => (s.id === "r5" ? "Login Folder" : undefined);
	const collator = new Intl.Collator(undefined, { sensitivity: "base" });
	const titleOf = (s: SessionInfo) => s.title ?? s.firstMessage;
	const rows = sessions.map(s => ({
		id: s.id,
		title: s.title ?? "",
		auto: s.autoTitle ?? "",
		first: s.firstMessage,
		scope: { cwd: s.cwd, path: s.path },
		time: Date.parse(s.modified),
		alpha: sessions.filter(other => collator.compare(titleOf(other), titleOf(s)) < 0).length,
	}));
	const searches = [
		"",
		" ",
		"login",
		"LOGIN FIX",
		"fix login",
		"lf",
		"lgn",
		"lgi",
		"lgn fx",
		"log\tin",
		"redirect",
		"lat",
		"folder",
		"한글",
		"🐈",
		"r5",
		"missing",
		"repo:acme",
		"repo:app LF",
		"path:3.jsonl",
		"repo:tool path:dev",
		"'login'",
		"task　fix",
	];
	const rankings = rosters.flatMap(list =>
		searches.flatMap(query =>
			[true, false].flatMap(alpha => [true, false].map(labels => ({ list, query, alpha, labels }))),
		),
	);
	compare(
		"finder_rank",
		rankings.map(({ list, query, alpha, labels }) => ({
			query,
			alpha,
			rows: list.map(s => ({ ...rows[sessions.indexOf(s)], label: labels ? (label(s) ?? "") : "" })),
		})),
		({ query, alpha }, i) => {
			const { list, labels } = rankings[i];
			return rankSessions(list, query, alpha ? "alpha" : "recent", undefined, labels ? label : undefined).map(
				s => s.id,
			);
		},
	);

	const compact = ({ id, path }: SessionInfo) => ({ id, path });
	const ids = (list: SessionInfo[]) => list.map(s => s.id);
	const candidates = sessions.slice(0, 4);
	const duplicate = { ...candidates[0], id: "other" };
	const sources = [candidates, [...candidates].reverse(), [duplicate, ...candidates], []];
	const subsets = Array.from({ length: 1 << candidates.length }, (_, mask) =>
		candidates.filter((_, i) => mask & (1 << i)),
	);
	const merges = sources.flatMap(source =>
		subsets.flatMap(ranked =>
			subsets.map(found => ({ source, ranked: [...ranked].reverse(), paths: found.map(s => s.path) })),
		),
	);
	compare(
		"finder_merge",
		merges.map(({ source, ranked, paths }) => ({ source: source.map(compact), ranked: ranked.map(compact), paths })),
		({ paths }, i) => {
			const { source, ranked } = merges[i];
			const result = mergeContentMatches(ranked, source, new Set(paths));
			return { ids: ids(result), reused: result === ranked };
		},
	);

	const groups = sources.flatMap(list =>
		subsets.flatMap(tabs => subsets.map(hidden => ({ list, open: tabs.map(s => s.path), hidden: ids(hidden) }))),
	);
	compare(
		"finder_groups",
		groups.map(({ list, open, hidden }) => ({ ranked: list.map(compact), open, hidden })),
		({ open, hidden }, i) => {
			const { list } = groups[i];
			const tabs = new Set(open);
			const { held, rest } = partitionSessions(
				list,
				path => (tabs.has(path) ? true : undefined),
				hidden.length ? (s, tab) => Boolean(tab) || !hidden.includes(s.id) : undefined,
			);
			return { held: ids(held), rest: ids(rest) };
		},
	);
}
