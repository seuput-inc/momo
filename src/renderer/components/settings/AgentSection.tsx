import { useCallback, useEffect, useId, useRef, useState } from "react";
import { AUTO_OPEN_CHANGES_PREF, AUTO_PREVIEW_DEV_SERVER_PREF } from "../../../shared/desktop-prefs";
import { ECC_PREF } from "../../../shared/ecc";
import { PSTACK_PREF } from "../../../shared/pstack";
import { captureContext, METER_BARS, openMicrophone } from "../../lib/dictation-capture";
import { captureMicrophone, listMicrophones, type MicrophoneCapture } from "../../lib/dictation-live";
import { useT } from "../../lib/i18n";
import { useSettingsStore } from "../../stores/settings";
import { Button, ProgressBar, Select, TextArea } from "../common";
import { AgentModes } from "./AgentModes";
import { AutoTitleRow } from "./AutoTitleRow";
import { CompactionLimitsSection } from "./CompactionLimitsSection";
import { ComputerUseRow } from "./ComputerUseRow";
import { DefaultBrowserRow } from "./DefaultBrowserRow";
import { DirectSummaryModelRow } from "./DirectSummaryModelRow";
import { IdleStopRow } from "./IdleStopRow";
import { JudgeAssistRow } from "./JudgeAssistRow";
import { NextPromptRow } from "./NextPromptRow";
import { OwnedSchemaSettings, useOwnedSchemaGroups } from "./OwnedSchemaSettings";
import { PreviewMemorySaverRows } from "./PreviewMemorySaverRows";
import { SchemaField, SchemaSection } from "./SchemaField";
import { PrefSwitchRow, SettingsAdvanced, SettingsRow, SettingsSection, SettingsSwitchRow } from "./SettingsLayout";
import type { AgentSettingsGroup } from "./settings-catalog";
import { useSettingsData } from "./settings-data";
import { useMainPreference, usePreference } from "./shared";
import { TranscriptionTargetRow } from "./TranscriptionTargetRow";

const MESSAGE_PATHS = ["steeringMode", "followUpMode", "interruptMode", "retry.maxRetries", "tui.renderMermaid"];
const AGENT_GROUPS: readonly { group: AgentSettingsGroup; titleKey: string }[] = [
	{ group: "messages", titleKey: "settings.agent.messages" },
	{ group: "modes", titleKey: "settings.agent.modes" },
	{ group: "context", titleKey: "settings.agent.context" },
	{ group: "io", titleKey: "settings.agent.io" },
];
const asString = (value: unknown) => (typeof value === "string" ? value : "");

function DictationRows() {
	const t = useT();
	const sttEnabled = useSettingsStore(state => state.sttEnabled);
	const [microphone, setMicrophone] = usePreference("dictationMicrophone", { parse: asString, fallback: "" });
	const [storedTerms, setStoredTerms] = usePreference("dictationTerms", { parse: asString, fallback: "" });
	const [cleanup, setCleanup] = useMainPreference("dictationCleanup", false);
	const [terms, setTerms] = useState<string | null>(null);
	const [inputs, setInputs] = useState<{ deviceId: string; label: string }[]>([]);
	const [level, setLevel] = useState<number | null>(null);
	const test = useRef<{ capture: MicrophoneCapture | null; timer: ReturnType<typeof setTimeout> } | null>(null);
	const termsId = useId();

	const refreshInputs = useCallback(() => {
		listMicrophones()
			.then(setInputs)
			.catch(() => {});
	}, []);
	useEffect(() => {
		if (!sttEnabled) return;
		refreshInputs();
		navigator.mediaDevices?.addEventListener?.("devicechange", refreshInputs);
		return () => navigator.mediaDevices?.removeEventListener?.("devicechange", refreshInputs);
	}, [sttEnabled, refreshInputs]);

	const stopTest = useCallback(() => {
		const running = test.current;
		test.current = null;
		if (!running) return;
		clearTimeout(running.timer);
		running.capture?.close();
		setLevel(null);
	}, []);
	useEffect(() => stopTest, [stopTest]);

	const startTest = () => {
		stopTest();
		const running: NonNullable<typeof test.current> = { capture: null, timer: setTimeout(stopTest, 10_000) };
		test.current = running;
		setLevel(0);
		let context: AudioContext;
		try {
			context = captureContext();
		} catch {
			stopTest();
			return;
		}
		openMicrophone(microphone || undefined)
			.then(stream => {
				if (test.current !== running) {
					for (const track of stream.getTracks()) track.stop();
					void context.close();
					return;
				}
				running.capture = captureMicrophone(
					stream,
					null,
					levels => setLevel(levels.reduce((sum, value) => sum + value, 0) / METER_BARS),
					context,
				);
				refreshInputs();
			})
			.catch(() => {
				void context.close();
				stopTest();
			});
	};

	if (!sttEnabled) return null;
	const options = [
		{ value: "", label: t("settings.dictation.microphoneDefault") },
		...inputs.map((input, index) => ({
			value: input.deviceId,
			label: input.label || t("settings.dictation.microphoneUnnamed", { number: index + 1 }),
		})),
	];
	if (microphone && !inputs.some(input => input.deviceId === microphone))
		options.push({ value: microphone, label: t("settings.dictation.microphoneUnnamed", { number: options.length }) });
	return (
		<>
			<SettingsRow
				control={
					<div className="flex min-w-0 items-center gap-2">
						<Select
							aria-label={t("settings.dictation.microphone")}
							onChange={event => {
								stopTest();
								setMicrophone(event.target.value);
							}}
							options={options}
							value={microphone}
						/>
						<Button onClick={level === null ? startTest : stopTest} size="sm" variant="secondary">
							{level === null ? t("settings.dictation.test") : t("settings.dictation.testStop")}
						</Button>
					</div>
				}
				footer={
					level === null ? undefined : (
						<div className="max-w-60 py-1" data-dictation-test-level>
							<ProgressBar
								animate={false}
								ariaLabel={t("settings.dictation.testLevel")}
								value={level}
								valueText=""
							/>
						</div>
					)
				}
				id="setting-gui-dictationMicrophone"
				label={t("settings.dictation.microphone")}
			/>
			<TranscriptionTargetRow />
			<SettingsRow htmlFor={termsId} id="setting-gui-dictationTerms" label={t("settings.dictation.terms")}>
				<TextArea
					id={termsId}
					mono
					onBlur={() => {
						if (terms !== null && terms !== storedTerms) setStoredTerms(terms);
						setTerms(null);
					}}
					onChange={event => setTerms(event.target.value)}
					placeholder={t("settings.dictation.termsPlaceholder")}
					rows={3}
					spellCheck={false}
					value={terms ?? storedTerms}
				/>
			</SettingsRow>
			<SettingsSwitchRow
				checked={cleanup}
				id="setting-gui-dictationCleanup"
				label={t("settings.dictation.cleanup")}
				onCheckedChange={setCleanup}
			/>
		</>
	);
}

export function AgentSection() {
	const t = useT();
	const { sidecarReady, loadState } = useSettingsData();
	const hasStock = sidecarReady && loadState !== "error";
	const sttEnabled = useSettingsStore(state => state.sttEnabled);
	const stockGroups = {
		messages: useOwnedSchemaGroups({ section: "agent", group: "messages" }).size > 0,
		modes: useOwnedSchemaGroups({ section: "agent", group: "modes" }).size > 0,
		context: useOwnedSchemaGroups({ section: "agent", group: "context" }).size > 0,
		io: useOwnedSchemaGroups({ section: "agent", group: "io" }).size > 0,
	} satisfies Record<AgentSettingsGroup, boolean>;
	return (
		<>
			<SchemaSection id="settings-agent-messages" paths={MESSAGE_PATHS} title={t("settings.agent.messages")} />
			<SettingsSection id="settings-agent-suggestions" scope="app" title={t("settings.agent.suggestions")}>
				<NextPromptRow />
			</SettingsSection>
			<SettingsSection id="settings-agent-titles" scope="app" title={t("settings.agent.titles")}>
				<AutoTitleRow />
			</SettingsSection>
			<SettingsSection id="settings-agent-automation" scope="app" title={t("settings.agent.automation")}>
				<JudgeAssistRow />
				<DirectSummaryModelRow />
				<PrefSwitchRow fallback id="setting-gui-pstack" label={t("settings.gui.pstack")} prefKey={PSTACK_PREF} />
				<PrefSwitchRow fallback id="setting-gui-ecc" label={t("settings.gui.ecc")} prefKey={ECC_PREF} />
				<DefaultBrowserRow />
				<ComputerUseRow />
				<IdleStopRow />
			</SettingsSection>
			{hasStock && (
				<>
					<SettingsSection id="settings-agent-modes" title={t("settings.agent.modes")}>
						<AgentModes />
					</SettingsSection>
					<SettingsSection id="settings-agent-context" title={t("settings.agent.context")}>
						<SchemaField path="compaction.enabled" />
						<CompactionLimitsSection />
					</SettingsSection>
				</>
			)}
			{(hasStock || sttEnabled) && (
				<SettingsSection id="settings-agent-dictation" title={t("settings.dictation.title")}>
					<SchemaField path="stt.enabled" />
					<SchemaField path="stt.submitTrigger" />
					<DictationRows />
				</SettingsSection>
			)}
			<SettingsAdvanced>
				<SettingsSection id="settings-agent-automation-more" scope="app" title={t("settings.agent.automation")}>
					<PrefSwitchRow
						id="setting-gui-autoPreviewDevServer"
						label={t("settings.gui.autoPreviewDevServer")}
						prefKey={AUTO_PREVIEW_DEV_SERVER_PREF}
					/>
					<PreviewMemorySaverRows />
					<PrefSwitchRow
						id="setting-gui-autoOpenChanges"
						label={t("settings.gui.autoOpenChanges")}
						prefKey={AUTO_OPEN_CHANGES_PREF}
					/>
				</SettingsSection>
				{AGENT_GROUPS.filter(({ group }) => stockGroups[group]).map(({ group, titleKey }) => (
					<SettingsSection id={`settings-agent-${group}-more`} key={group} title={t(titleKey)}>
						<OwnedSchemaSettings group={group} section="agent" />
					</SettingsSection>
				))}
			</SettingsAdvanced>
		</>
	);
}
