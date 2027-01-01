import { inBotRoot, registeredBotPath, replacementChat } from "../../src/shared/bot-row-owners";
import { isNativeSessionId } from "../../src/shared/native-session";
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
}
