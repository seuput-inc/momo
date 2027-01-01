import {
	botChatFolder,
	botFolderNamed,
	botFolderOf,
	botRowOwners,
	inBotRoot,
	orphanBotRow,
	registeredBotPath,
	replacementChat,
} from "../../src/shared/bot-row-owners";
import { isNativeSessionId } from "../../src/shared/native-session";
import { normalizeSessionPathKey } from "../../src/shared/session-path-match";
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
	const paths = [
		"",
		"thread_A",
		"thread_a",
		"thread_B",
		"/tmp/a",
		"/private/tmp/a",
		"C:\\Old",
		"c:/old",
		"C:/OLD",
		"//host/share/x",
		"\\\\host\\share\\x",
		"/home",
		"/chat",
		"__proto__",
	];
	const registries = hosts.flatMap(windows =>
		paths.flatMap(path =>
			paths.flatMap(target =>
				[[], ["thread_A", "/tmp/a"], ["thread_B", "C:\\Old"], ["/home", "/private/tmp/a", "//host/share/x"]].map(
					sessions => {
						const aliases = [
							"thread_a",
							"/private/tmp/a",
							"C:\\Old",
							"c:/old",
							"//host/share/x",
							"__proto__",
							"",
							"/chat",
						].map(old => ({ old, current: old === "c:/old" ? "thread_B" : target }));
						return {
							windows,
							path,
							home: sessions.length ? "/home" : null,
							chatHome: "/chat",
							sessions,
							aliases,
							native: [path, target, "thread_B"].filter(isNativeSessionId),
						};
					},
				),
			),
		),
	);
	const registry = (q: (typeof registries)[number]) => ({
		...q,
		sessionAliases: Object.fromEntries(q.aliases.map(({ old, current }) => [old, current])),
	});
	compare("owner_alias", registries, q => replacementChat(registry(q), q.path, q) ?? null);
	compare("owner_registered", registries, q => registeredBotPath(registry(q), q.path, q) ?? null);
	const bots: Parameters<typeof botRowOwners>[0] = [
		{
			name: "Alpha",
			folder: "/tmp/.momo/bots/a",
			home: "/home",
			chatHome: "/chat",
			sessions: ["thread_A", "/tmp/a"],
			sessionAliases: { "/old": "thread_A", "C:\\Old": "thread_A", "/gone": "missing" },
		},
		{ folder: "/custom", home: null, sessions: ["/old", "thread_B"], sessionAliases: { "/home": "thread_B" } },
		{
			name: "Beta",
			folder: "C:\\Users\\A\\.momo\\bots\\a",
			home: "/home",
			sessions: ["//host/share/x"],
			sessionAliases: { "/old": "//host/share/x" },
		},
		{ folder: "/u/.omp/bots/a", home: "thread_B", sessions: [], sessionAliases: {} },
	];
	const groups = [[], ...bots.map(bot => [bot]), bots, [...bots].reverse()];
	const indexed = hosts.flatMap(windows =>
		groups.map(group => {
			const records = group.map(({ sessionAliases, ...bot }) => {
				const aliases = Object.entries(sessionAliases ?? {}).map(([old, current]) => ({ old, current }));
				return {
					...bot,
					aliases,
					native: aliases.flatMap(({ old, current }) => [old, current]).filter(isNativeSessionId),
				};
			});
			return { windows, bots: records, owners: botRowOwners(group, { windows }) };
		}),
	);
	const lookups = indexed.flatMap(({ windows, bots }, index) =>
		[...paths, "/old", "/gone", ...dirs].map(path => ({ windows, bots, path, index })),
	);
	compare("owner_index", lookups, ({ index, path, windows }) => {
		const { owners } = indexed[index];
		return {
			home: owners.homeName(path) ?? null,
			chat: botChatFolder(owners, path) ?? null,
			folder: botFolderNamed(owners, path) ?? null,
			replacement: owners.replacements.get(normalizeSessionPathKey(path, { windows })) ?? null,
		};
	});
	const scenarios = [
		{ root: "/tmp/.momo/bots", cwd: "/private/tmp/.momo/bots/a/sub" },
		{ root: "/tmp/.momo/bots", cwd: "/tmp/.momo/bots/a/../sub" },
		{ root: "/tmp/.momo/bots", cwd: "/tmp/.momo/bots/gone" },
		{ root: "/u/.momo/bots", cwd: "/u/.omp/bots/a/sub" },
		{ root: "C:\\Users\\A\\.momo\\bots", cwd: "c:/users/a/.momo/bots/A/sub" },
		{ root: "/managed", cwd: "/custom" },
		{ root: "/managed", cwd: "/custom/sub" },
		{ root: "", cwd: "/tmp/.momo/bots/a/sub" },
		{ root: "/", cwd: "/custom/한글/🍑" },
		{ root: "/custom", cwd: "/custom/sub" },
	];
	const rows = indexed.flatMap(({ windows, bots }, index) =>
		scenarios.flatMap(({ root, cwd }) =>
			["", "/home", "/old", "/gone", "/private/tmp/a", "thread_B", "unknown"].flatMap(path =>
				[undefined, "/chat"].map(viewPath => ({ windows, bots, index, root, cwd, path, viewPath })),
			),
		),
	);
	compare("owner_folder", rows, row => {
		const { owners } = indexed[row.index];
		return { folder: botFolderOf(owners, row, row.root) ?? null, orphan: orphanBotRow(owners, row, row.root) };
	});
}
