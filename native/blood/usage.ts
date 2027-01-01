import {
	isPermanentRefreshFailure,
	isUsageSort,
	nextUsageSort,
	refreshFailureCode,
} from "../../src/shared/usage-overview";
import type { Compare } from "./verify";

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
}
