import { pageTabId } from "../../src/renderer/lib/page-tab-memory";
import { activeAccounts } from "../../src/renderer/lib/tab-accounts";
import { opensOffStrip, restoredOnStrip, type TabSnapshotEntry } from "../../src/renderer/lib/tab-snapshot";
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
}
