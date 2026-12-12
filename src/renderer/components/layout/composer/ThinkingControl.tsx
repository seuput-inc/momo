/**
 * Thinking level field for the model picker (its one home: the Run settings popover has none): an
 * explicit choice among every selector the ACTIVE MODEL supports — auto and the model's own effort ladder from
 * get_state, never Off (#244) — never a blind cycler.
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

import { Gauge, Zap } from "lucide-react";
import { useId, useState } from "react";
import type { ThinkingLevel } from "../../../../shared/rpc-types";
import { useT } from "../../../lib/i18n";
import { useTabRpc } from "../../../lib/tab-rpc";
import { effortLabel, heldEffort, modelEffortOptions } from "../../../lib/thinking-label";
import { type SpeedMode, speedModeOf, speedModeOptions, useModelStore } from "../../../stores/model";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { useTabsStore } from "../../../stores/tabs";
import {
	applyEffort,
	pickerEffort,
	pickerLevels,
	pickerNative,
	queueTurnSelection,
} from "../../../stores/turn-selection";
import { SegmentedChoice } from "../../common";

export type ThinkingSelector = ThinkingLevel | "auto";

/** The selector the composer shows: what the user configured, else the effective level. */
export function useThinkingSelector(): ThinkingSelector {
	const picked = useModelStore(pickerEffort);
	const adjustable = useModelStore(s => pickerNative(s) && pickerLevels(s).length >= 2);
	return picked ?? (adjustable ? "auto" : "off");
}

/** The model picker's effort row: its label over the radio row, nothing under it (the labels say each level). */
export function ThinkingLevelField({ levels }: { levels?: readonly ThinkingLevel[] }) {
	const t = useT();
	const rpc = useTabRpc();
	const tabId = useRuntimeTabId();

	const reported = useModelStore(pickerLevels);
	const available = levels ?? reported;
	const current = useThinkingSelector();
	const picked = useModelStore(pickerEffort);
	const nativeBackend = useModelStore(pickerNative);
	const labelId = useId();
	const options = modelEffortOptions(available, nativeBackend);

	if (options.length === 0) {
		return (
			<div className="flex flex-col gap-1.5">
				<span className="text-sc-sm font-medium text-(--sc-text)">{t("input.runSettings.thinking")}</span>
				<p className="text-sc-sm text-(--sc-text-muted)">{t("input.thinking.unsupported")}</p>
			</div>
		);
	}

	const select = (level: ThinkingSelector) => {
		const id = tabId ?? useTabsStore.getState().activeTabId;
		if (!queueTurnSelection(id, { effort: level })) void applyEffort(id, rpc, level);
	};

	const selected = nativeBackend && available.length < 2 ? picked : current;
	const held = heldEffort(options, selected) as ThinkingSelector | null;
	return (
		<div className="flex flex-col gap-1.5" data-thinking-level>
			<span data-thinking-label className="text-sc-sm font-medium text-(--sc-text)" id={labelId}>
				{t("input.runSettings.thinking")}
			</span>
			<SegmentedChoice
				aria-labelledby={labelId}
				className={
					options.length > 5
						? "w-full flex-wrap [&>button]:min-w-max [&>button]:basis-1/5"
						: "w-full flex-wrap [&>button]:min-w-max"
				}
				fit="auto"
				onChange={select}
				optionAttr="data-thinking-option"
				reselect={held !== null && held !== selected}
				options={options.map(option => ({ value: option, label: effortLabel(t, option) }))}
				value={held}
			/>
		</div>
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
			<span data-thinking-label className="text-sc-sm font-medium text-(--sc-text)" id={labelId}>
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
			{/* Only a state to know: a tier left on that this model does not serve. Each tier names itself. */}
			{idle && (
				<span className="text-sc-xs text-(--sc-text-muted)" data-speed-inactive>
					{t("input.runSettings.fastInactive")}
				</span>
			)}
		</div>
	);
}

/** The thinking level as the composer names it: Auto names the effort it picked once stock has classified a turn. */
export function useThinkingName(): string {
	const t = useT();
	const thinking = useThinkingSelector();
	const picked = useModelStore(pickerEffort);
	const autoResolved = useModelStore(s => (s.nextTurn ? undefined : s.thinkingAutoResolved));
	const available = useModelStore(pickerLevels);
	const nativeBackend = useModelStore(pickerNative);
	if (available.length === 0) return t("input.thinking.name.off");
	// A provider CLI's lane with no level picked runs at its CLI's default, never "off" (see ThinkingLevelField).
	if (nativeBackend && available.length < 2 && !(picked && (available as readonly string[]).includes(picked)))
		return t("input.thinking.name.default");
	return thinking === "auto" && autoResolved
		? t("input.thinking.autoResolved", { level: effortLabel(t, autoResolved) })
		: effortLabel(t, thinking);
}

/** The speed tiers that are on: what the Run chip shows as a glyph and spells in its name. */
export function useSpeedState() {
	return {
		fast: useModelStore(s => s.fastModeEnabled),
		ultrafast: useModelStore(s => s.ultrafastEnabled),
		slow: useModelStore(s => s.slowModeEnabled),
	};
}
