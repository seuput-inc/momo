/**
 * One line of Settings › Updates & about › CLI tools (`CliToolsSection.tsx`): mark, name, version, whose copy, state,
 * then the one action at the right edge. The state takes what is left and is cut with its tooltip; only a window too
 * narrow for 6rem of it wraps it under the name. `children` (a download's bar, a failure's reason, a held version's
 * line) are the only things that add a line.
 */
import type { ReactNode } from "react";
import { useT } from "../../lib/i18n";

export function ToolLine({
	row,
	rowId,
	phase,
	mark,
	name,
	version,
	badge,
	status,
	extra,
	action,
	children,
}: {
	/** What the line is about (a CLI's kind, `omp`): its `data-cli-tools-row` and the suffix of its test ids. */
	row: string;
	rowId: string;
	phase: string;
	mark: ReactNode;
	name: string;
	version: string | null;
	badge?: ReactNode;
	status: string;
	/** A short fact after the state, on the same line. */
	extra?: ReactNode;
	action: ReactNode;
	children?: ReactNode;
}) {
	const t = useT();
	return (
		<div
			className="settings-row scroll-mt-4 py-1"
			data-cli-tools-row={row}
			data-phase={phase}
			data-setting-row="true"
			id={rowId}
		>
			<div className="flex min-h-(--sc-control-md) min-w-0 items-center gap-2">
				<div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-2">
					<span className="flex shrink-0 items-center gap-2">
						{mark}
						<span className="text-sc-md font-medium text-(--sc-text)">{name}</span>
					</span>
					{version && (
						<span
							className="shrink-0 text-sc-sm text-(--sc-text-secondary) tabular-nums"
							data-testid={`cli-tools-version-${row}`}
						>
							{t("cliTools.version", { version })}
						</span>
					)}
					{badge}
					<span className="flex min-w-0 flex-1 basis-24 gap-x-2 text-sc-sm text-(--sc-text-muted)">
						<span className="min-w-0 truncate" data-testid={`cli-tools-status-${row}`} title={status}>
							{status}
						</span>
						{extra}
					</span>
				</div>
				<div className="flex shrink-0 items-center">{action}</div>
			</div>
			{children}
		</div>
	);
}
