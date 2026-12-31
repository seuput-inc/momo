import { costKinds } from "../../src/renderer/lib/spend";
import { effortLabel, heldEffort, modelEffortOptions } from "../../src/renderer/lib/thinking-label";
import { usageLimitLabel, usageWindowName } from "../../src/renderer/lib/usage-labels";
import { THINKING_LEVEL_VALUES } from "../../src/shared/rpc-types";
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

	const levels = ["", "auto", ...THINKING_LEVEL_VALUES, "custom", "other"];
	const choices = [];
	for (const nativeBackend of [false, true]) {
		choices.push({ available: [], nativeBackend });
		for (const a of levels)
			for (const b of levels) for (const c of levels) choices.push({ available: [a, b, c], nativeBackend });
	}
	compare("effort_options", choices, ({ available, nativeBackend }) => modelEffortOptions(available, nativeBackend));

	const selections = [];
	for (const options of [
		[],
		["low"],
		["off"],
		["high", "low"],
		["high", "auto"],
		["auto", "minimal", "max"],
		levels,
	]) {
		for (const held of [null, ...levels, "missing", "한글"]) selections.push({ options, held });
	}
	compare("effort_held", selections, ({ options, held }) => ({
		selected: heldEffort(options, held),
		label: held === null ? null : effortLabel(translate, held),
	}));

	const costs = [];
	for (const model of [undefined, "", "plain", "/model", "sub/model", "paid/", "free/model", "new/x/y", "SUB/model"]) {
		for (const cost of [undefined, -1, 0, 0.125, 10])
			for (const split of [undefined, { charged: 0, estimate: 0 }, { charged: 0.25, estimate: 2 }]) {
				for (const billing of [
					undefined,
					[],
					[
						["sub", "subscription"],
						["paid", "metered"],
						["free", "free"],
					],
				] as const) {
					costs.push({ model, cost, split, billing: billing?.map(([provider, kind]) => ({ provider, kind })) });
				}
			}
	}
	compare("cost_kinds", costs, ({ billing, ...usage }) =>
		costKinds(usage, billing && Object.fromEntries(billing.map(({ provider, kind }) => [provider, kind]))),
	);
}
