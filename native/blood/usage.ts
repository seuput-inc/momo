import { isUsageSort, nextUsageSort } from "../../src/shared/usage-overview";
import type { Compare } from "./verify";

export function verifyUsage(compare: Compare) {
	const fields = [undefined, "", "usage", "name", "asc", "desc", "Usage", "ASC", " desc", "기타"];
	compare(
		"usage_sort",
		fields.flatMap(key => fields.map(order => ({ key, order }))),
		value => (isUsageSort(value) ? nextUsageSort(value) : null),
	);
}
