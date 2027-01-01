import {
	isPermanentRefreshFailure,
	isSuppressedTransientFailure,
	isUsageSort,
	nextUsageSort,
	refreshFailureCode,
	type UsageEntry,
	type UsageEntryState,
	usageNeedsAttention,
} from "../../src/shared/usage-overview";
import type { Compare } from "./verify";

export function usageEntry({
	state,
	windows,
	primary,
}: {
	state: UsageEntryState;
	windows: { id: string; used?: number }[];
	primary?: string;
}): UsageEntry {
	return {
		key: "demo",
		accountId: "demo",
		accountLabel: "",
		backend: { kind: "omp" },
		provider: "demo",
		primary,
		state,
		windows: windows.map(w => ({ ...w, label: "", status: "ok", kind: "other" })),
	};
}

export function verifyUsage(compare: Compare) {
	const fields = [undefined, "", "usage", "name", "asc", "desc", "Usage", "ASC", " desc", "기타"];
	compare(
		"usage_sort",
		fields.flatMap(key => fields.map(order => ({ key, order }))),
		value => (isUsageSort(value) ? nextUsageSort(value) : null),
	);
	const permanent = ["agy_missing", "agy_update", "omp_update", "binary_missing", "signin_scope", "no_quota"];
	const codes = [
		"",
		"429",
		"503",
		"network",
		"timeout",
		"locked",
		"실패",
		"⚠️",
		...permanent.flatMap(code => [code, code.toUpperCase(), " " + code, code + " ", code + "_extra"]),
	];
	const messages = codes.flatMap(code =>
		["", ":", "::", ":19.6.0", ": 응답: 없음 ", ":\n다시 시도", ":no_quota", ":🧪:x"].map(suffix => code + suffix),
	);
	compare("usage_failure", messages, refreshFailureCode);
	compare("usage_permanent", messages, isPermanentRefreshFailure);
	const states: UsageEntryState[] = [
		{ state: "ok" },
		{ state: "auth_expired" },
		{ state: "unsupported" },
		{ state: "no_data" },
		...messages.map(message => ({ state: "refresh_failed" as const, message })),
	];
	const windows = [[], [undefined], [0], [1.25], [undefined, 0], [0.5, undefined], [undefined, undefined, 0.75]];
	const entries = states.flatMap(state =>
		windows.map(values => ({ state, windows: values.map((used, i) => ({ id: String(i), used })) })),
	);
	compare("usage_suppress", entries, row => isSuppressedTransientFailure(usageEntry(row)));
	compare("usage_attention", entries, row => usageNeedsAttention(usageEntry(row)));
}
