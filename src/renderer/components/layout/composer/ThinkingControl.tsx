/**
 * Thinking level field for the composer's Run settings popover: an explicit
 * choice among every selector the ACTIVE MODEL supports — off, auto, and the
 * model's own effort ladder from get_state — never a blind cycler.
 *
 * Data comes from the model store (`thinkingConfigured`, `availableThinkingLevels`,
 * hydrated from get_state and thinking_level_changed events); selection goes
 * through `set_thinking_level`, which the agent resolves/clamps per model. The
 * receipt is authoritative and is applied directly, but only to the tab and
 * session that asked.
 *
 * Speed tier field beside it (`SpeedModeField`): Standard, Fast and Ultrafast as one explicit choice, offered only where
 * the active model has a faster tier (`fastModeSupported` / `ultrafastSupported`, from get_state — stock's own
 * preconditions on OMP, Rust `agent::speed` on agent lanes). A model with no faster tier shows no row: no fake modes.
 * Selection goes through the model store's `setSpeedMode`, whose receipt is authoritative. Both fields live in this
 * first-screen module because the model picker and the lazily loaded account picker share them: a module only the
 * pickers import would make the dialogs' chunk export it and lose its facade (`scripts/pwa-plugin.ts`).
 */

import { Brain, Gauge, Zap } from "lucide-react";
import { useId, useState } from "react";
import { type RpcThinkingLevelState, THINKING_LEVEL_VALUES, type ThinkingLevel } from "../../../../shared/rpc-types";
import { useT } from "../../../lib/i18n";
import { useTabRpc } from "../../../lib/tab-rpc";
import { type ModelStore, type SpeedMode, speedModeOf, speedModeOptions, useModelStore } from "../../../stores/model";
import { useSessionStore } from "../../../stores/session";
import { sessionRuntimeStore, useRuntimeTabId } from "../../../stores/session-runtime-context";
import { useTabsStore } from "../../../stores/tabs";
import { toastError } from "../../../stores/toast";
import { SegmentedChoice } from "../../common";
import { ChoiceRow } from "./ChoiceRow";

export type ThinkingSelector = ThinkingLevel | "auto";

/** Option order: off, auto, then the model's ladder (already ascending). */
export function thinkingOptions(available: readonly ThinkingLevel[]): ThinkingSelector[] {
	// Defensive: keep only known levels, never offer a value the model rejected.
	const ladder = THINKING_LEVEL_VALUES.filter(level => level !== "off" && available.includes(level));
	return ["off", "auto", ...ladder];
}

/** The selector the composer shows: what the user configured, else the effective level. */
export function useThinkingSelector(): ThinkingSelector {
	const thinkingLevel = useModelStore(s => s.thinkingLevel);
	const configured = useModelStore(s => s.thinkingConfigured);
	return configured ?? thinkingLevel ?? "off";
}

/** `row` (default): the Run sheet's one-line segmented row; `segmented`: the radio row with its label and caption (the model picker's effort row). */
export function ThinkingLevelField({ variant = "row" }: { variant?: "row" | "segmented" }) {
	const t = useT();
	const rpc = useTabRpc();
	const tabId = useRuntimeTabId();
	const modelStore = sessionRuntimeStore<ModelStore>(tabId, "model");
	const available = useModelStore(s => s.availableThinkingLevels);
	const current = useThinkingSelector();
	const nativeBackend = useModelStore(s => s.nativeBackend);
	const hintId = useId();

	if (available.length === 0) {
		return (
			<div className="flex flex-col gap-1.5">
				<span className="text-sc-sm font-medium text-(--sc-text)">{t("input.runSettings.thinking")}</span>
				<p className="text-sc-sm text-(--sc-text-muted)">{t("input.thinking.unsupported")}</p>
			</div>
		);
	}

	const select = (level: ThinkingSelector) => {
		const fallbackTabId = useTabsStore.getState().activeTabId;
		const fallbackSessionId = useSessionStore.getState().sessionId;
		void rpc
			.setThinkingLevel(level)
			.then(res => {
				if (!res.success) {
					toastError({ title: t("input.thinking.failed"), error: res });
					return;
				}
				// The receipt is authoritative after model support / session-ceiling
				// clamps. Apply it directly so a missed/batched event cannot leave the
				// selector visually stuck on its previous value.
				const state = res.data as RpcThinkingLevelState | undefined;
				if (!state) return;
				if (
					!modelStore &&
					(useTabsStore.getState().activeTabId !== fallbackTabId ||
						useSessionStore.getState().sessionId !== fallbackSessionId)
				)
					return;
				// A new pick starts over: auto names its effort again after the next turn.
				(modelStore ?? useModelStore).setState({
					thinkingLevel: state.thinkingLevel,
					thinkingConfigured: state.thinkingConfigured,
					thinkingAutoResolved: undefined,
				});
			})
			.catch(error => {
				toastError({ title: t("input.thinking.failed"), error });
			});
	};

	const options = nativeBackend
		? THINKING_LEVEL_VALUES.filter(level => available.includes(level))
		: thinkingOptions(available);
	if (variant === "segmented") {
		return (
			<div className="flex flex-col gap-1.5" data-thinking-level>
				<span className="text-sc-sm font-medium text-(--sc-text)" id={`${hintId}-label`}>
					{t("input.runSettings.thinking")}
				</span>
				<SegmentedChoice
					aria-labelledby={`${hintId}-label`}
					className="w-full"
					fit="equal"
					onChange={select}
					optionAttr="data-thinking-option"
					options={options.map(option => ({ value: option, label: t(`input.thinking.name.${option}`) }))}
					value={current}
				/>
				<span className="text-sc-xs text-(--sc-text-muted)" id={hintId}>
					{t(`input.thinking.level.${current}`)}
				</span>
			</div>
		);
	}

	return (
		<ChoiceRow
			icon={Brain}
			info={t(`input.thinking.level.${current}`)}
			label={t("input.runSettings.thinking")}
			onChange={select}
			optionAttr="data-thinking-option"
			options={options.map(option => ({
				value: option,
				label: t(`input.thinking.short.${option}`),
				name: t(`input.thinking.name.${option}`),
			}))}
			rowAttrs={{ "data-thinking-level": true }}
			selectOnArrow
			value={current}
		/>
	);
}

/** The Run sheet's glyphs for the same tiers; Standard has none. */
const ICONS = { standard: undefined, fast: Zap, ultrafast: Gauge } as const;

/** The tiers the active model offers; empty when it has none faster than Standard. */
export function useSpeedModeOptions(): SpeedMode[] {
	const fastModeSupported = useModelStore(s => s.fastModeSupported);
	const ultrafastSupported = useModelStore(s => s.ultrafastSupported);
	const options = speedModeOptions({ fastModeSupported, ultrafastSupported });
	return options.length > 1 ? options : [];
}

export function SpeedModeField() {
	const t = useT();
	const labelId = useId();
	const options = useSpeedModeOptions();
	const fastModeEnabled = useModelStore(s => s.fastModeEnabled);
	const fastModeActive = useModelStore(s => s.fastModeActive);
	const ultrafastEnabled = useModelStore(s => s.ultrafastEnabled);
	const setSpeedMode = useModelStore(s => s.setSpeedMode);
	const [pending, setPending] = useState(false);
	if (options.length === 0) return null;

	const current = speedModeOf({ fastModeEnabled, ultrafastEnabled });
	const select = (mode: SpeedMode) => {
		if (pending || mode === current) return;
		setPending(true);
		void setSpeedMode(mode).finally(() => setPending(false));
	};
	const idle = current !== "standard" && !fastModeActive;
	return (
		<div className="flex flex-col gap-1.5" data-speed-mode={current}>
			<span className="text-sc-sm font-medium text-(--sc-text)" id={labelId}>
				{t("input.speed.label")}
			</span>
			<SegmentedChoice
				aria-busy={pending}
				aria-labelledby={labelId}
				className="w-full"
				fit="equal"
				onChange={select}
				optionAttr="data-speed-option"
				options={options.map(mode => ({ value: mode, label: t(`input.speed.name.${mode}`), icon: ICONS[mode] }))}
				value={current}
			/>
			<span className="text-sc-xs text-(--sc-text-muted)">
				{idle
					? `${t(`input.speed.desc.${current}`)} ${t("input.runSettings.fastInactive")}`
					: t(`input.speed.desc.${current}`)}
			</span>
		</div>
	);
}

/** The thinking level as the composer names it: Auto names the effort it picked once stock has classified a turn. */
export function useThinkingName(): string {
	const t = useT();
	const thinking = useThinkingSelector();
	const autoResolved = useModelStore(s => s.thinkingAutoResolved);
	const supportsThinking = useModelStore(s => s.availableThinkingLevels.length > 0);
	if (!supportsThinking) return t("input.thinking.name.off");
	return thinking === "auto" && autoResolved
		? t("input.thinking.autoResolved", { level: t(`input.thinking.name.${autoResolved}`) })
		: t(`input.thinking.name.${thinking}`);
}

/** The speed tiers that are on: what the Run chip shows as a glyph and spells in its name. */
export function useSpeedState() {
	return {
		fast: useModelStore(s => s.fastModeEnabled),
		ultrafast: useModelStore(s => s.ultrafastEnabled),
		slow: useModelStore(s => s.slowModeEnabled),
	};
}
