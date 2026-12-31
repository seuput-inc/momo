import { usageLimitLabel, usageWindowName } from "../../src/renderer/lib/usage-labels";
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

	const limits = [];
	for (const id of [
		"anthropic:5h",
		"anthropic:7d",
		"anthropic:7d:opus",
		"anthropic:7d:sonnet",
		"anthropic:7d:fable",
		"anthropic:extra",
		"other",
		"",
	]) {
		for (const windowId of [undefined, "weekly", "5h", "other", "1d"])
			for (const windowLabel of [undefined, "", "Week", "주😀"]) {
				for (const label of ["Week", "Week (tier)", "Week(tier)", "Week (", "주😀", "주😀 (팀)", "Custom"])
					limits.push({ id, windowId, windowLabel, label });
			}
	}
	compare("limit_label", limits, limit => usageLimitLabel(limit, translate));
}
