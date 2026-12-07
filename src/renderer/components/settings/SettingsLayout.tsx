import { ChevronRight } from "lucide-react";
import { type ReactNode, useId, useState } from "react";
import { useT } from "../../lib/i18n";
import { Banner, Button, Input, type InputProps, Select, type SelectOption, Switch } from "../common";
import { type SettingRowProps, SettingRow as SettingsRow } from "../common/SettingRow";
import { useDraftText, useMainPreference } from "./shared";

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

/** The row's main control with extra content beside it (`before` a select or switch, `after` an input). */
function controlCluster(main: ReactNode, before?: ReactNode, after?: ReactNode, always = false): ReactNode {
	if (!always && !before && !after) return main;
	return (
		<span className="flex items-center justify-end gap-2">
			{before}
			{main}
			{after}
		</span>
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
			control={controlCluster(
				<Switch checked={checked} disabled={disabled || asking} id={switchId} onCheckedChange={change} />,
				extra,
				undefined,
				true,
			)}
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

export interface SettingsSelectRowProps extends Omit<SettingRowProps, "control" | "htmlFor"> {
	value: string;
	onValueChange: (value: string) => void;
	options: readonly SelectOption[];
	disabled?: boolean;
	controlSize?: "sm" | "md" | "lg";
	selectClassName?: string;
	extra?: ReactNode;
}

/** A settings row whose right-column control is a labeled `<Select>`. */
export function SettingsSelectRow({
	value,
	onValueChange,
	options,
	disabled,
	controlSize,
	selectClassName,
	extra,
	...rowProps
}: SettingsSelectRowProps) {
	const selectId = useId();
	return (
		<SettingsRow
			{...rowProps}
			control={controlCluster(
				<Select
					className={selectClassName}
					controlSize={controlSize}
					disabled={disabled}
					id={selectId}
					onChange={event => onValueChange(event.target.value)}
					options={options}
					value={value}
				/>,
				extra,
			)}
			htmlFor={selectId}
		/>
	);
}

/** A switch row wired directly to a boolean main-process preference. */
export function PrefSwitchRow({
	prefKey,
	fallback = false,
	...rowProps
}: {
	prefKey: string;
	fallback?: boolean;
} & Omit<SettingsSwitchRowProps, "checked" | "onCheckedChange">) {
	const [checked, setChecked] = useMainPreference(prefKey, fallback);
	return <SettingsSwitchRow {...rowProps} checked={checked} onCheckedChange={setChecked} />;
}

/** A settings row whose right-column control is a labeled `<Input>`, with an optional suffix after it. */
export function SettingsInputRow({
	input,
	suffix,
	...rowProps
}: Omit<SettingRowProps, "control" | "htmlFor"> & { input: InputProps; suffix?: ReactNode }) {
	const inputId = useId();
	return (
		<SettingsRow
			{...rowProps}
			control={controlCluster(<Input id={inputId} {...input} />, undefined, suffix)}
			htmlFor={inputId}
		/>
	);
}

/** A settings row whose right-column control is a clamped integer draft input committing on blur/Enter. */
export function SettingsNumberRow({
	value,
	onCommit,
	min,
	max,
	fallback,
	disabled,
	controlSize = "sm",
	inputClassName = "w-24",
	inputProps,
	...rowProps
}: Omit<SettingRowProps, "control" | "htmlFor"> & {
	value: number;
	onCommit: (next: number) => void;
	min: number;
	max: number;
	fallback?: number;
	disabled?: boolean;
	controlSize?: "sm" | "md" | "lg";
	inputClassName?: string;
	suffix?: ReactNode;
	inputProps?: Record<string, string | number | boolean | undefined>;
}) {
	const committed = String(value);
	const draft = useDraftText(committed, raw => {
		const trimmed = raw.trim();
		const parsed = trimmed === "" ? (fallback ?? value) : Number(trimmed);
		if (!Number.isFinite(parsed)) {
			draft.setDraft(committed);
			return;
		}
		const clamped = Math.min(max, Math.max(min, Math.round(parsed)));
		draft.setDraft(String(clamped));
		if (clamped !== value) onCommit(clamped);
	});
	return (
		<SettingsInputRow
			{...rowProps}
			input={{
				...inputProps,
				...draft.inputProps,
				className: inputClassName,
				controlSize,
				disabled,
				inputMode: "numeric",
				max,
				min,
				type: "number",
			}}
		/>
	);
}
