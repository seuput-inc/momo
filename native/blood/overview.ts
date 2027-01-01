import type { UsageEntry, UsageWindowInfo } from "../../src/shared/usage-overview";
import { usageEntry } from "./usage";
import type { Compare } from "./verify";

export async function verifyOverview(compare: Compare) {
	const {
		compactWindows,
		failureText,
		geminiPool,
		percentText,
		refreshFailedKey,
		resetCompact,
		windowLengthLabel,
		windowLabel,
		windowPools,
	} = await import("../../src/renderer/components/usage/usage-display");
	const shares = new Set([0, -1, 1, 1.25, 10]);
	for (let i = 0; i <= 200; i++) {
		const half = (i + 0.5) / 100;
		for (const step of [-1, 0, 1]) shares.add(half + step * Number.EPSILON);
	}
	compare("overview_percent", [null, ...shares], value => percentText(value ?? undefined));
	const resets = [-1, 0, 1700000000000].flatMap(now => {
		const times = new Set([0, now]);
		for (const seconds of [0, 1, 59, 60, 61, 3599, 3600, 3660, 7200, 86399, 86400, 90000, 604800])
			for (const delta of [-1, 0, 1]) times.add(now + seconds * 1000 + delta);
		return [null, ...times].map(at => ({ now, at }));
	});
	compare("overview_reset", resets, ({ at, now }) => resetCompact(at ?? undefined, now));
	const groups = [undefined, "", "Gemini", "GEMINI", "Claude/GPT", "기타", "My Gemini Pro"];
	const rows: UsageWindowInfo[][] = [[]];
	for (const a of groups)
		for (const b of groups)
			for (const mask of [0, 1, 2, 3, 4, 7, 8, 10, 15]) {
				rows.push(
					[a, b, a, b].map((group, i) => ({
						id: String(i),
						kind: i < 2 ? "five_hour" : "weekly",
						group,
						used: mask & (1 << i) ? i / 4 : undefined,
						label: "",
						status: "ok",
					})),
				);
			}
	const ids = (windows: UsageWindowInfo[]) => windows.map(w => w.id);
	compare("overview_pools", rows, windows =>
		windowPools(windows).map(pool => ({ group: pool.group, ids: ids(pool.windows) })),
	);
	const backends: UsageEntry["backend"][] = [
		{ kind: "omp" },
		{ kind: "provider_cli", provider: "codex" },
		{ kind: "provider_cli", provider: "antigravity" },
	];
	const base = usageEntry({ state: { state: "ok" }, windows: [] });
	const poolCases = rows.flatMap(windows => backends.map(backend => ({ backend, windows })));
	compare("overview_gemini", poolCases, input => {
		const pool = geminiPool({ ...base, ...input });
		return pool ? ids(pool) : null;
	});
	const compactCases = poolCases.map((input, i) => ({
		...input,
		primary: [null, "0", "1", "2", "3", "missing"][Math.floor(i / backends.length) % 6],
	}));
	compare("overview_compact", compactCases, ({ backend, windows, primary }) => {
		const entry = { ...base, backend, windows, primary: primary ?? undefined };
		return ids(compactWindows(entry, geminiPool(entry)));
	});
	const codes = [
		"unreachable",
		"unreadable",
		"http",
		"rate_limited",
		"renews_on_run",
		"signin_scope",
		"signed_out",
		"timeout",
		"agy_missing",
		"agy_update",
		"omp_update",
		"no_quota",
		"server",
		"no_report",
		"credential",
		"binary_missing",
		"unknown",
		"",
		"연결 실패",
	];
	const messages = codes.flatMap(code =>
		[...new Set([code, code.toUpperCase(), code + " "])].flatMap(prefix =>
			["", ":", ":19.6.0", "::", " :x", ":503: retry", ":\n재시도", ":🧪", ": "].map(suffix => prefix + suffix),
		),
	);
	compare("display_status", messages, refreshFailedKey);
	compare(
		"display_reason",
		messages.flatMap(message => ["", "Demo", "공급자 🧪"].map(name => ({ message, name }))),
		({ message, name }) => {
			let args: Record<string, string | number> | null = null;
			const text = failureText(message, name, (key, params) => {
				args = params ?? null;
				return key;
			});
			return { text, args };
		},
	);
	const kinds: UsageWindowInfo["kind"][] = ["five_hour", "daily", "weekly", "monthly", "model", "other"];
	const periods: UsageWindowInfo[] = kinds.flatMap(kind =>
		["", "Model A", "주간", " "].flatMap(label =>
			[undefined, -1, 0, 1, 59999, 60000, 3600000, 3660000, 86400000, 90000000].map(durationMs => ({
				id: "7d:demo",
				label,
				kind,
				durationMs,
				status: "ok" as const,
			})),
		),
	);
	const translate = (key: string) => "@" + key;
	compare("display_period", periods, window => windowLengthLabel(window, translate));
	const labels = periods.flatMap(period =>
		groups.flatMap(group =>
			[undefined, "", " · ", "\n"].map(separator => ({ window: { ...period, group }, separator })),
		),
	);
	compare("display_group", labels, ({ window, separator }) => windowLabel(window, translate, separator));
}
