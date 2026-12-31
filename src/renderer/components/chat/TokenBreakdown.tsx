import type { ComponentProps } from "react";
import { formatPercent, uiLocale } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { Popover, ProgressBar, SectionLabel } from "../common";
import type { TokenCounts } from "./token-counts";

interface Share {
	label: string;
	color: string;
	value: number;
}

const count = (tokens: number) => tokens.toLocaleString(uiLocale());

function Shares({ title, rows, total }: { title: string; rows: Share[]; total: number }) {
	return (
		<>
			<ProgressBar ariaLabel={title} className="my-2" segments={rows} />
			<dl className="grid gap-y-1.5 text-sc-sm">
				{rows.map(({ color, label, value }) => {
					const percent = (value / total) * 100;
					return (
						<div className="flex items-center gap-2" key={label}>
							<dt className="flex min-w-0 flex-1 items-center gap-2 text-(--sc-text-secondary)">
								<span aria-hidden className="size-2 shrink-0 rounded-full" style={{ backgroundColor: color }} />
								{label}
							</dt>
							<dd className="font-medium">{count(value)}</dd>
							<dd className="w-[7ch] text-right text-sc-xs text-(--sc-text-muted)">
								{percent > 0 && percent < 0.1
									? "<0.1%"
									: percent < 100 && percent > 99.9
										? ">99.9%"
										: formatPercent(percent)}
							</dd>
						</div>
					);
				})}
			</dl>
		</>
	);
}

type Props = Pick<ComponentProps<typeof Popover>, "open" | "onClose" | "anchorRef" | "ariaLabel"> & {
	counts: TokenCounts;
};

export default function TokenBreakdown({ counts, ...props }: Props) {
	const t = useT();
	const { input, cacheRead, output, cacheWrite, inputBreakdown: split } = counts;
	const total = input + cacheRead + output;
	const generated = { label: t("stats.requests.detail.output"), color: "var(--sc-syntax-string)", value: output };
	const usage = [
		{ label: t("chat.tokens.fresh"), color: "var(--sc-accent)", value: input },
		{ label: t("chat.tokens.reused"), color: "var(--sc-info)", value: cacheRead },
		generated,
	];
	const categories: Share[] = [];
	if (split) {
		categories.push(
			{ label: t("contextUsage.category.system"), color: "var(--sc-text-subtle)", value: split.system },
			{ label: t("contextUsage.category.tools"), color: "var(--sc-info)", value: split.tools },
			{ label: t("chat.tokens.conversation"), color: "var(--sc-accent)", value: split.conversation },
		);
		const other = input + cacheRead - split.system - split.tools - split.conversation;
		if (other > 0) categories.push({ label: t("chat.tokens.unknown"), color: "var(--sc-line-strong)", value: other });
		categories.push(generated);
	}
	return (
		<Popover {...props} placement="top-end" className="w-80 tabular-nums">
			<div className="flex items-baseline justify-between gap-2">
				<SectionLabel size="title">{props.ariaLabel}</SectionLabel>
				<strong className="text-sc-md">{count(total)}</strong>
			</div>
			<Shares title={props.ariaLabel} rows={usage} total={total} />
			{cacheWrite > 0 && (
				<p className="mt-1.5 text-sc-xs text-(--sc-text-muted)">
					{t("chat.tokens.writes", { count: count(cacheWrite) })}
				</p>
			)}
			{split ? (
				<div className="mt-3 border-t border-(--sc-line) pt-3">
					<SectionLabel>{t("chat.tokens.estimate")}</SectionLabel>
					<Shares title={t("chat.tokens.estimate")} rows={categories} total={total} />
				</div>
			) : input + cacheRead > 0 ? (
				<p className="mt-2 text-sc-xs text-(--sc-text-muted)">{t("chat.tokens.unavailable")}</p>
			) : null}
		</Popover>
	);
}
