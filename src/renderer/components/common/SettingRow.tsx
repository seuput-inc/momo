import { type ReactNode, useId } from "react";
import { cx } from "../../lib/format";
import { SettingInfo, splitDescription } from "./SettingInfo";
export interface SettingRowProps {
	id?: string;
	label: ReactNode;
	/** One short line (inline), a longer string (info tooltip) or a node (a visible muted note). */
	description?: ReactNode;
	/** Badge next to the label (restart required, changed). */
	badge?: ReactNode;
	/** id of the control the label names. */
	htmlFor?: string;
	/** Right-column control (Select, Input, Switch, Button). */
	control?: ReactNode;
	/** Full-width content under the label (lists, structured editors). */
	children?: ReactNode;
	/** Extra content under the row (errors, source details, lists); starts at the label column. */
	footer?: ReactNode;
	/** A short fact about the control (a version, space used, a last check), small and muted under it. */
	status?: ReactNode;
	/** Boolean rows and one-button rows keep the control compact and right-aligned (never stacked on a phone). */
	compactControl?: boolean;
	/** Every string description goes behind the info glyph, however short (a row that must stay one line). */
	tipOnly?: boolean;
	className?: string;
}

export function SettingRow({
	id,
	label,
	description,
	badge,
	htmlFor,
	control,
	children,
	footer,
	status,
	compactControl,
	tipOnly,
	className,
}: SettingRowProps) {
	const descriptionId = useId();
	const LabelTag = htmlFor ? "label" : "span";

	const { inline, tip, note } = splitDescription(description, tipOnly);
	return (
		<div className={cx("settings-row scroll-mt-4 min-h-10 py-1", className)} data-setting-row="true" id={id}>
			<div
				className={cx(
					"settings-field-row",
					// A row without a control gives its whole width to the label and its content.
					(compactControl || control === undefined) && "settings-field-row-compact",
				)}
			>
				<div className="flex min-h-(--sc-control-md) min-w-0 items-center gap-2">
					<div className="min-w-0 flex-1">
						<div className="flex flex-wrap items-center gap-x-2 gap-y-0.5">
							<LabelTag className="text-sc-md font-medium text-(--sc-text)" htmlFor={htmlFor}>
								{label}
							</LabelTag>
							{badge}
							{tip !== undefined && <SettingInfo text={tip} />}
							{inline !== undefined && (
								<span
									className="min-w-0 truncate text-sc-xs break-keep text-(--sc-text-muted)"
									data-setting-desc
									id={descriptionId}
									title={inline}
								>
									{inline}
								</span>
							)}
						</div>
						{note && (
							<p className="text-sc-xs break-words break-keep text-(--sc-text-muted)" id={descriptionId}>
								{note}
							</p>
						)}
					</div>
				</div>
				{(control !== undefined || status !== undefined) && (
					<div className="settings-field-control">
						{control}
						{status !== undefined && (
							<p className="mt-0.5 text-sc-xs break-keep text-(--sc-text-muted)" data-setting-status>
								{status}
							</p>
						)}
					</div>
				)}
			</div>
			{children !== undefined && <div className="mt-1 min-w-0">{children}</div>}
			{footer !== undefined && <div>{footer}</div>}
		</div>
	);
}
