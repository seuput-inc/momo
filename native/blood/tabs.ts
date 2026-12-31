import { pageTabId } from "../../src/renderer/lib/page-tab-memory";
import { activeAccounts } from "../../src/renderer/lib/tab-accounts";
import { opensOffStrip, restoredOnStrip, type TabSnapshotEntry } from "../../src/renderer/lib/tab-snapshot";
import { mergeStrip } from "../../src/renderer/stores/page-tabs";
import { sessionPathOptionsForDevice } from "../../src/renderer/stores/remote";
import { type SessionTab, tabSessionKeys } from "../../src/renderer/stores/tabs";
import { isNativeSessionId } from "../../src/shared/native-session";
import { normalizeSessionPathKey } from "../../src/shared/session-path-match";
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

	const markers = [true, undefined] as const;
	const openers = [undefined, "", "source"];
	const snapshots: TabSnapshotEntry[] = [];
	for (const openedBy of openers)
		for (const openedBySession of openers)
			for (const background of markers)
				for (const agentOpened of markers)
					for (const stripHidden of markers)
						for (const stripVisible of [undefined, false, true])
							snapshots.push({
								id: "t",
								kind: "agent",
								cwd: "",
								openedBy,
								openedBySession,
								background,
								agentOpened,
								stripHidden,
								stripVisible,
							});
	compare("tab_visibility", snapshots, t => ({ off: opensOffStrip(t), visible: restoredOnStrip(t) }));

	const reports = [undefined, "", "A", "a", "가", " "].flatMap(account =>
		[undefined, false, true].map(active => ({ account, active })),
	);
	const series: (typeof reports)[] = [[]];
	for (const a of reports) {
		series.push([a]);
		for (const b of reports) {
			series.push([a, b]);
			if (a.active && a.account) for (const c of reports) series.push([a, b, c]);
		}
	}
	compare("tab_accounts", series, activeAccounts);

	const identities = [];
	for (const device of [undefined, "east", "west"])
		for (const sessionPath of [undefined, "", "/s/a.jsonl", "C:\\S\\B.jsonl", "/가/🚀.jsonl"])
			for (const pendingSessionPath of [undefined, "", "/s/p.jsonl"])
				for (const sessionId of [undefined, "", "x", "native:123", "tab:old", "a.jsonl", "가"]) {
					const options = sessionPathOptionsForDevice(device);
					const path = (value?: string) =>
						value === undefined ? undefined : normalizeSessionPathKey(value, options);
					identities.push({
						device,
						sessionId,
						current: path(sessionPath),
						pending: path(pendingSessionPath),
						fallback: sessionId && isNativeSessionId(sessionId) ? path(sessionId) : undefined,
						sessionPath,
						pendingSessionPath,
					});
				}
	compare("session_keys", identities, tabSessionKeys);

	const session = (id: string, sessionId: string): SessionTab => ({
		id,
		sessionId,
		cwd: "",
		kind: "agent",
		status: "ready",
		unreadDone: false,
	});
	const a = session("a", "first"),
		b = session("b", "second"),
		c = session("c", "first");
	const entries = [
		{ id: "a" },
		{ id: "b" },
		{ id: "gone" },
		{ id: "old", keys: ["lost", "\0id\0first"] },
		{ id: "bot:p" },
		{ id: "room:q" },
	];
	const saved = [[], ...entries.flatMap(x => entries.flatMap(y => entries.map(z => [x, y, z])))];
	const strips = [];
	for (const tabs of [[], [a], [b, a], [a, b, c]])
		for (const pageIds of [[], ["bot:p"], ["bot:p", "room:q"]])
			for (const order of saved) {
				strips.push({ sessions: tabs.map(t => ({ id: t.id, keys: tabSessionKeys(t) })), pages: pageIds, order });
			}
	const byId = new Map([a, b, c].map(t => [t.id, t]));
	compare("strip_merge", strips, s =>
		mergeStrip(
			s.sessions.map(t => byId.get(t.id)!),
			s.pages.map(id => ({
				id,
				kind: id.startsWith("bot:") ? "bot" : "room",
				key: id.slice(id.indexOf(":") + 1),
				view: "",
			})),
			s.order,
		).map(t => t.id),
	);
}
