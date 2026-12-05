import { ChevronRight } from "lucide-react";
import { type ReactNode, useId, useState } from "react";
import { useT } from "../../lib/i18n";
import { Banner, Button, Switch } from "../common";
import { SettingRow as SettingsRow } from "../common/SettingRow";

export { SettingsGroup as SettingsSection, SettingsScopeProvider } from "../common/SettingsGroup";
export { SettingsRow };
/**
 * Rarely changed settings, folded at the end of a section. `label` names a fold that sits
 * beside another "Advanced" (the Run popover's Autopilot options above its own Advanced).
 */
export function SettingsAdvanced({ children, label }: { children: ReactNode; label?: string }) {
	const t = useT();
	return (
		<details className="settings-advanced group/advanced" data-settings-advanced="true">
			<summary className="flex min-h-(--sc-control-sm) w-fit max-w-full cursor-pointer list-none items-center gap-1.5 rounded-(--sc-radius-sm) text-sc-sm font-medium text-(--sc-text-secondary) select-none hover:text-(--sc-text) focus-visible:outline-(length:--sc-focus-width) focus-visible:outline-(--sc-focus-ring) [&::-webkit-details-marker]:hidden">
				<ChevronRight
					aria-hidden
					className="omp-disclosure-chevron size-(--sc-icon-sm) shrink-0 group-open/advanced:rotate-90"
				/>
				{label ?? t("settings.advancedGroup")}
			</summary>
			<div className="settings-advanced-body">{children}</div>
		</details>
	);
}

export interface SettingsSwitchRowProps {
	id?: string;
	label: ReactNode;
	description?: ReactNode;
	badge?: ReactNode;
	checked: boolean;
	onCheckedChange: (checked: boolean) => void;
	disabled?: boolean;
	footer?: ReactNode;
	/** Extra right-column content before the switch (a "reset" ghost button). */
	extra?: ReactNode;
	compactControl?: boolean;
	/** The value that needs an explicit "Accept risk" before it is written, and why. */
	risk?: { value: boolean; warning: ReactNode };
	/** Every string description goes behind the info glyph (see `SettingsRow`). */
	tipOnly?: boolean;
}

export function SettingsSwitchRow({
	id,
	label,
	description,
	badge,
	checked,
	onCheckedChange,
	disabled,
	footer,
	extra,
	compactControl,
	risk,
	tipOnly,
}: SettingsSwitchRowProps) {
	const t = useT();
	const switchId = useId();
	const [asking, setAsking] = useState(false);
	const change = (next: boolean) => {
		if (risk && next === risk.value) setAsking(true);
		else onCheckedChange(next);
	};
	return (
		<SettingsRow
			badge={badge}
			compactControl={compactControl ?? !extra}
			control={
				<span className="flex items-center justify-end gap-2">
					{extra}
					<Switch checked={checked} disabled={disabled || asking} id={switchId} onCheckedChange={change} />
				</span>
			}
			description={description}
			tipOnly={tipOnly}
			footer={
				<>
					{asking && risk && (
						<Banner
							actions={
								<>
									<Button
										data-risk-accept
										onClick={() => {
											setAsking(false);
											onCheckedChange(risk.value);
										}}
										size="sm"
										variant="danger"
									>
										{t("settings.risk.accept")}
									</Button>
									<Button autoFocus onClick={() => setAsking(false)} size="sm" variant="ghost">
										{t("common.cancel")}
									</Button>
								</>
							}
							className="mt-2"
							live
							title={t("settings.risk.title")}
							variant="warning"
						>
							{risk.warning}
						</Banner>
					)}
					{footer}
				</>
			}
			htmlFor={switchId}
			id={id}
			label={label}
		/>
	);
}
