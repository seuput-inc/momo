import { usageWindowName } from "../../src/renderer/lib/usage-labels";
import type { Compare } from "./verify";

function translate(key: string, params?: Record<string, string | number>) {
	return params ? key + "=" + params.count : key;
}
export function verifyLabels(compare: Compare) {
	const names = new Set(["", "daily", "weekly", "monthly", "1w", "WEEKLY", "1h\n"]);
	for (const n of ["", "0", "01", "7", "007", "12", "168", "9999", "-1", " 2", "2.5", "١"]) {
		for (const unit of ["d", "h", "D", "H", "w", "m", "h ", ""]) names.add(n + unit);
	}
	compare("window_name", [...names], id => usageWindowName(id, translate) ?? null);
}
