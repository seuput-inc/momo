/**
 * Settings › Appearance: theme (inline swatches), text size and density,
 * and how conversations render; the follow-agent-theme switch and the paste
 * threshold fold under Advanced. Every control applies immediately.
 */

import { Gauge, Shrink, Smile, Target, TextQuote } from "lucide-react";
import { type ReactNode, useId, useState } from "react";
import {
	type GuiDisplayBoolField,
	saveGuiPreference,
	setDisplayPreference,
	useDisplayPreference,
} from "../../lib/display-preferences";
import { useT } from "../../lib/i18n";
import { setCodeLineNumbersPref } from "../../lib/markdown";
import { toast } from "../../stores/toast";
import { type TranscriptDetail, useUiStore } from "../../stores/ui";
import { webRuntime } from "../../web/runtime";
import { Badge, Button, Input } from "../common";
import { DesktopPetRow } from "../pet/DesktopPetRow";
import { SettingsAdvanced, SettingsRow, SettingsSection, SettingsSelectRow, SettingsSwitchRow } from "./SettingsLayout";
import { onDraftKeyDown, useAsyncAction, useAsyncRead } from "./shared";
import { TerminalAppearanceSection } from "./TerminalAppearanceSection";
import { ThemePicker } from "./ThemePicker";
import { ThinkingDisplayRow } from "./ThinkingDisplayRow";

const FONT_SIZES = [12, 13, 14, 15, 16, 17, 18, 20] as const;

/** The display preferences that are their own switch, with their glyphs (hiding thinking is `ThinkingDisplayRow`'s). */
const DISPLAY_ICONS: Record<Exclude<GuiDisplayBoolField, "hideThinkingBlock">, ReactNode> = {
	proseOnlyThinking: <TextQuote />,
	showTokenUsage: <Gauge />,
	collapseCompacted: <Shrink />,
	goalStatusInFooter: <Target />,
	emojiAutocomplete: <Smile />,
};

/**
 * A display preference that, until changed here, follows the omp setting of
 * the same name; once set in momo a reset returns it to following omp.
 */
export function DisplayPreferenceRow({ field }: { field: keyof typeof DISPLAY_ICONS }) {
	const t = useT();
	const value = useDisplayPreference(field);
	const overridden = useUiStore(state => state.displayPreferences[field] != null);
	const action = useAsyncAction();
	const save = (next: boolean | null) => void action.run(() => setDisplayPreference(field, next));
	return (
		<SettingsSwitchRow
			checked={value}
			disabled={action.busy}
			extra={
				overridden ? (
					<Button disabled={action.busy} onClick={() => save(null)} size="sm" variant="ghost">
						{t("settings.display.inherit")}
					</Button>
				) : undefined
			}
			id={`setting-gui-${field}`}
			label={t(`settings.display.${field}`)}
			onCheckedChange={save}
		/>
	);
}

/**
 * A paired web device keeps everything on this page for itself (shared/device-prefs.ts): the shim stores it in
 * the device's own record on the host, so the computer's look and this device's never move each other.
 */
function ThisDeviceNote() {
	const t = useT();
	if (!webRuntime()) return null;
	return (
		<p
			className="mb-3 flex items-center gap-2 text-sc-md break-keep text-(--sc-text-muted)"
			data-device-prefs-note="true"
		>
			<Badge variant="accent">{t("settings.appearance.thisDevice")}</Badge>
			<span className="min-w-0 truncate">{t("settings.appearance.thisDeviceShort")}</span>
		</p>
	);
}

export function AppearanceSection() {
	const t = useT();
	const fontSize = useUiStore(state => state.fontSize);
	const compactDensity = useUiStore(state => state.compactDensity);
	const colorBlindMode = useUiStore(state => state.colorBlindMode);
	const reduceVisualEffects = useUiStore(state => state.reduceVisualEffects);
	const followAgentTheme = useUiStore(state => state.followAgentTheme);
	const transcriptDetail = useUiStore(state => state.transcriptDetail);
	const pasteMenuThreshold = useDisplayPreference("pasteMenuThreshold");
	const mobileEnterSends = useUiStore(state => state.displayPreferences.mobileEnterSends === true);
	const [pasteThresholdDraft, setPasteThresholdDraft] = useState<string | null>(null);
	const storedLineNumbers = useAsyncRead(() => window.omp.prefs.get("codeLineNumbers"));
	const [lineNumbersOverride, setLineNumbersOverride] = useState<boolean | null>(null);
	const codeLineNumbers = lineNumbersOverride ?? storedLineNumbers === true;
	const pasteId = useId();

	const applyStorePreference = (
		key: "compactDensity" | "colorBlindMode" | "followAgentTheme" | "reduceVisualEffects",
		value: boolean,
	) => {
		void saveGuiPreference(key, value, () => useUiStore.setState({ [key]: value }));
	};

	const commitPasteThreshold = () => {
		if (pasteThresholdDraft === null) return;
		const value = Number(pasteThresholdDraft);
		if (pasteThresholdDraft.trim() === "" || !Number.isInteger(value) || value < 0) {
			toast({ variant: "error", message: t("settings.editors.errNumber") });
			return;
		}
		void setDisplayPreference("pasteMenuThreshold", value).then(ok => {
			if (ok) setPasteThresholdDraft(null);
		});
	};

	const fontSizeOptions = [
		{ value: "default", label: t("settings.gui.fontSizeDefault", { size: 13 }) },
		...(fontSize !== undefined && !FONT_SIZES.some(size => size === fontSize)
			? [{ value: String(fontSize), label: t("settings.gui.fontSizeOption", { size: fontSize }) }]
			: []),
		...FONT_SIZES.map(size => ({ value: String(size), label: t("settings.gui.fontSizeOption", { size }) })),
	];

	return (
		<>
			<ThisDeviceNote />
			<SettingsSection title={t("settings.appearance.theme")}>
				<ThemePicker />
				<DesktopPetRow />
			</SettingsSection>

			<SettingsSection title={t("settings.appearance.text")}>
				<SettingsSelectRow
					id="setting-gui-fontSize"
					label={t("settings.gui.fontSize")}
					onValueChange={value => {
						const next = value === "default" ? undefined : Number(value);
						void saveGuiPreference("fontSize", next, () => useUiStore.getState().setFontSize(next));
					}}
					options={fontSizeOptions}
					value={fontSize !== undefined ? String(fontSize) : "default"}
				/>
				<SettingsSwitchRow
					checked={compactDensity}
					id="setting-gui-compactDensity"
					label={t("settings.gui.compactDensity")}
					onCheckedChange={value => applyStorePreference("compactDensity", value)}
				/>
				<SettingsSwitchRow
					checked={colorBlindMode}
					id="setting-gui-colorBlindMode"
					label={t("settings.gui.colorBlindMode")}
					onCheckedChange={value => applyStorePreference("colorBlindMode", value)}
				/>
				<SettingsSwitchRow
					checked={reduceVisualEffects}
					id="setting-gui-reduceVisualEffects"
					label={t("settings.gui.reduceVisualEffects")}
					onCheckedChange={value => applyStorePreference("reduceVisualEffects", value)}
				/>
			</SettingsSection>

			<SettingsSection title={t("settings.display.title")}>
				<SettingsSelectRow
					id="setting-gui-transcriptDetail"
					label={t("settings.gui.transcriptDetail")}
					onValueChange={value => {
						const next = value as TranscriptDetail;
						void saveGuiPreference("transcriptDetail", next, () =>
							useUiStore.getState().setTranscriptDetail(next),
						);
					}}
					options={[
						{ value: "compact", label: t("settings.gui.transcript.compact") },
						{ value: "full", label: t("settings.gui.transcript.full") },
					]}
					value={transcriptDetail}
				/>
				<ThinkingDisplayRow />
				<SettingsSwitchRow
					checked={codeLineNumbers}
					id="setting-gui-lineNumbers"
					label={t("codeblock.lineNumbers")}
					onCheckedChange={next =>
						void setCodeLineNumbersPref(next).then(ok => {
							if (ok) setLineNumbersOverride(next);
						})
					}
				/>
				{(["proseOnlyThinking", "showTokenUsage", "collapseCompacted", "goalStatusInFooter"] as const).map(
					field => (
						<DisplayPreferenceRow field={field} key={field} />
					),
				)}
			</SettingsSection>
			<TerminalAppearanceSection />
			<SettingsSection title={t("settings.appearance.input")}>
				<DisplayPreferenceRow field="emojiAutocomplete" />
				<SettingsSwitchRow
					checked={mobileEnterSends}
					id="setting-gui-mobileEnterSends"
					label={t("settings.display.mobileEnterSends")}
					onCheckedChange={next => void setDisplayPreference("mobileEnterSends", next)}
				/>
			</SettingsSection>
			<SettingsAdvanced>
				<SettingsSection title={t("settings.appearance.theme")}>
					<SettingsSwitchRow
						checked={followAgentTheme}
						id="setting-gui-followAgentTheme"
						label={t("settings.gui.followAgentTheme")}
						onCheckedChange={value => applyStorePreference("followAgentTheme", value)}
					/>
				</SettingsSection>
				<SettingsSection title={t("settings.appearance.input")}>
					<SettingsRow
						control={
							<Input
								id={pasteId}
								min={0}
								onBlur={commitPasteThreshold}
								onChange={event => setPasteThresholdDraft(event.target.value)}
								onKeyDown={event => onDraftKeyDown(event, { onEnter: target => target.blur() })}
								step={1}
								type="number"
								value={pasteThresholdDraft ?? String(pasteMenuThreshold)}
							/>
						}
						htmlFor={pasteId}
						id="setting-gui-pasteMenuThreshold"
						label={t("settings.display.pasteMenuThreshold")}
					/>
				</SettingsSection>
			</SettingsAdvanced>
		</>
	);
}
