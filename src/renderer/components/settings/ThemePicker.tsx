import { useEffect, useState } from "react";
import { THEME_SETS, type ThemeSet } from "../../../shared/theme-names";
import { useT } from "../../lib/i18n";
import type { ThemeMode } from "../../lib/theme";
import {
	applyThemeSet,
	getPersistedThemeSelection,
	resolveTokenColor,
	THEMES,
	type ThemeDefinition,
	type ThemeSetChoice,
	themeSetChoice,
} from "../../lib/themes";
import { useUiStore } from "../../stores/ui";
import { ChoiceCards, SegmentedChoice } from "../common";
import { SettingsRow } from "./SettingsLayout";

const CODE_BARS = [
	["--sc-syntax-keyword", 2],
	["--sc-syntax-function", 3],
	["--sc-syntax-string", 4],
	["--sc-syntax-number", 2],
] as const;
const MODES: readonly ThemeMode[] = ["system", "light", "dark"];

export function ThemePreview({ theme }: { theme: ThemeDefinition }) {
	const color = (key: Parameters<typeof resolveTokenColor>[1]) => resolveTokenColor(theme, key);
	return (
		<span
			aria-hidden
			className="flex h-full w-full overflow-hidden"
			data-theme-preview={theme.label}
			style={{ background: color("--sc-surface-canvas") }}
		>
			<span
				className="h-full w-1/5 shrink-0"
				style={{ background: color("--sc-surface-sidebar"), borderRight: `1px solid ${color("--sc-line")}` }}
			/>
			<span className="flex min-w-0 flex-1 flex-col justify-center gap-1.5 px-2">
				<span className="flex items-center gap-1.5">
					<span className="h-1 w-1/2 rounded-(--sc-radius-full)" style={{ background: color("--sc-text") }} />
					<span className="h-1.5 w-1/4 rounded-(--sc-radius-full)" style={{ background: color("--sc-accent") }} />
				</span>
				<span className="h-1 w-2/3 rounded-(--sc-radius-full)" style={{ background: color("--sc-text-muted") }} />
				<span
					className="flex h-3 items-center gap-0.5 overflow-hidden rounded-(--sc-radius-sm) px-1"
					style={{ background: color("--sc-surface-sidebar") }}
				>
					{CODE_BARS.map(([token, weight]) => (
						<span
							className="h-1 min-w-0 rounded-(--sc-radius-full)"
							key={token}
							style={{ background: color(token), flex: weight }}
						/>
					))}
				</span>
			</span>
		</span>
	);
}

export function ThemeSetPreview({ set }: { set: ThemeSet }) {
	return (
		<>
			<span className="w-1/2 overflow-hidden">
				<ThemePreview theme={THEMES[set.light]} />
			</span>
			<span className="w-1/2 overflow-hidden">
				<ThemePreview theme={THEMES[set.dark]} />
			</span>
		</>
	);
}

export function ThemePicker() {
	const t = useT();
	const [choice, setChoice] = useState<ThemeSetChoice | null>(null);
	useEffect(() => {
		let cancelled = false;
		void getPersistedThemeSelection().then(selection => {
			if (!cancelled) setChoice(chosen => chosen ?? themeSetChoice(selection));
		});
		return () => {
			cancelled = true;
		};
	}, []);

	const uiTheme = useUiStore(state => state.theme);
	const mode = choice?.mode ?? uiTheme;
	const choose = (next: Partial<ThemeSetChoice>) => {
		const chosen = { set: choice?.set ?? themeSetChoice("system").set, mode, ...next };
		applyThemeSet(chosen);
		useUiStore.getState().setTheme(chosen.mode);
		setChoice(chosen);
	};

	return (
		<>
			<div className="scroll-mt-4 py-2" data-setting-row="true" id="setting-gui-theme">
				<ChoiceCards
					aria-label={t("settings.gui.theme")}
					className="settings-theme-grid"
					onChange={set => choose({ set })}
					optionAttr="data-theme-set"
					options={THEME_SETS.map(set => ({
						value: set.id,
						title: t(`themePicker.set.${set.id}.label`),
						preview: <ThemeSetPreview set={set} />,
					}))}
					value={choice?.set ?? null}
				/>
			</div>
			<SettingsRow
				control={
					<SegmentedChoice
						aria-label={t("themePicker.mode")}
						onChange={next => choose({ mode: next })}
						optionAttr="data-theme-mode"
						options={MODES.map(value => ({ value, label: t(`themePicker.mode.${value}`) }))}
						value={mode}
					/>
				}
				id="setting-gui-themeMode"
				label={t("themePicker.mode")}
			/>
		</>
	);
}
