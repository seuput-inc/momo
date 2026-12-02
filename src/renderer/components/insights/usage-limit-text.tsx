/**
 * What a stock usage report says beyond a share, in words: a limit's amount in its own unit (`limitValueText`) and the
 * figures some providers put only in notes (`NoteFacts`). Insights › Usage shows them on an OMP sign-in's card.
 */

import type { UsageLimit } from "../../../shared/rpc-types";

type Translate = (key: string, params?: Record<string, string | number>) => string;

export function limitValueText(limit: UsageLimit, t: Translate): string {
	const hasUnit = Boolean(limit.unit && limit.unit !== "unknown");
	if (!hasUnit && limit.usedFraction !== undefined) {
		return t("usage.valueUsed", { value: `${Number((limit.usedFraction * 100).toFixed(1))}%` });
	}
	const unit = limit.unit === "percent" ? "%" : hasUnit ? ` ${limit.unit}` : "";
	if (limit.used !== undefined && limit.limit !== undefined) {
		return `${limit.used.toFixed(limit.unit === "percent" ? 1 : 0)}${unit} / ${limit.limit.toFixed(0)}${unit}`;
	}
	if (limit.used !== undefined) return t("usage.valueUsed", { value: `${limit.used.toFixed(1)}${unit}` });
	if (limit.usedFraction !== undefined) return `${(limit.usedFraction * 100).toFixed(1)}%`;
	return t("usage.valueUnknown");
}

// Stock's devin, github-copilot and minimax-code usage providers put these figures only in notes.
// The renderer cannot import stock; retain the figures without rendering provider explanation sentences.
const NOTE_FACTS: readonly [RegExp, string, string][] = [
	[/^Overage balance: \$(-?\d+(?:\.\d+)?)$/, "usage.note.overageBalance", "$"],
	[/^Overage requests: (\d+)$/, "usage.note.overageRequests", ""],
	[/^Requests: (\d+\/\d+)$/, "usage.note.requests", ""],
	[/^Unlimited$/, "usage.note.unlimited", "∞"],
	[/^Requests deprioritized after a rate-limit burst\.$/, "usage.note.deprioritized", "↓"],
];

export function NoteFacts({ notes, t }: { notes: readonly string[] | undefined; t: Translate }) {
	const facts =
		notes?.flatMap(note => {
			for (const [pattern, key, prefix] of NOTE_FACTS) {
				const match = pattern.exec(note);
				if (match) return [{ key, value: `${prefix}${match[1] ?? ""}` }];
			}
			return [];
		}) ?? [];
	return facts.length > 0 ? (
		<dl className="flex flex-wrap gap-x-4 gap-y-1 text-sc-sm text-(--sc-text-secondary)">
			{facts.map(({ key, value }) => (
				<div className="flex gap-1.5" data-usage-fact={key} key={`${key}:${value}`}>
					<dt>{t(key)}</dt>
					<dd className="tabular-nums">{value}</dd>
				</div>
			))}
		</dl>
	) : null;
}
