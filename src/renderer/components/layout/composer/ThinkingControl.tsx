/**
 * Thinking level field for the model picker (its one home: the Run settings popover has none): an
 * explicit choice among every selector the ACTIVE MODEL supports — auto and the model's own effort ladder from
 * get_state, never Off (#244) — never a blind cycler. A ladder of two or more is a step slider (`StepSlider`: the held
 * level's name beside the label, the thumb livelier the higher the level); a single fixed level stays one segment.
 *
 * Data comes from the model store (`thinkingConfigured`, `availableThinkingLevels`,
 * hydrated from get_state and thinking_level_changed events); selection goes
 * through `set_thinking_level`, which the agent resolves/clamps per model. The
 * receipt is authoritative and is applied directly, but only to the tab and
 * session that asked.
 *
 * Speed tiers beside it (`SpeedModeField`, at the end of the thinking header): one icon toggle per faster tier (Zap for
 * Fast, Gauge for Ultrafast; `SpeedToggles`, which a role's model line shares), offered only where the active model
 * has that tier (`fastModeSupported` / `ultrafastSupported`, from get_state — stock's own preconditions on OMP, Rust
 * `agent::speed` on agent lanes). The tier that is on is pressed, and pressing it again is Standard. A model with no
 * faster tier shows no toggle: no fake modes.
 * Selection goes through the model store's `setSpeedMode`, whose receipt is authoritative. Both fields live in this
 * first-screen module because the model picker and the lazily loaded account picker share them: a module only the
 * pickers import would make the dialogs' chunk export it and lose its facade (`scripts/pwa-plugin.ts`).
 */

import { Gauge, Zap } from "lucide-react";
import { type ReactNode, useId, useState } from "react";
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
import { IconButton, SegmentedChoice, StepSlider } from "../../common";

export type ThinkingSelector = ThinkingLevel | "auto";

/** The selector the composer shows: what the user configured, else the effective level. */
export function useThinkingSelector(): ThinkingSelector {
	const picked = useModelStore(pickerEffort);
	const adjustable = useModelStore(s => pickerNative(s) && pickerLevels(s).length >= 2);
	return picked ?? (adjustable ? "auto" : "off");
}

/** Never apply the running turn's effort to a queued model or effort selection. */
function useAutoEffortLabel(t: ReturnType<typeof useT>) {
	const level = useModelStore(s =>
		s.thinkingConfigured === "auto" && !s.nextTurn ? s.thinkingAutoResolved : undefined,
	);
	return level ? t("input.thinking.autoResolved", { level: effortLabel(t, level) }) : undefined;
}

/**
 * The model picker's effort row: its label, the held level's name and `end` (the speed toggles) on one line over the
 * step slider, nothing under it but the steps' names.
 */
export function ThinkingLevelField({ levels, end }: { levels?: readonly ThinkingLevel[]; end?: ReactNode }) {
	const t = useT();
	const rpc = useTabRpc();
	const tabId = useRuntimeTabId();

	const reported = useModelStore(pickerLevels);
	const available = levels ?? reported;
	const current = useThinkingSelector();
	const autoLabel = useAutoEffortLabel(t);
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
	const named = options.map(option => ({ value: option, label: effortLabel(t, option) }));
	const reselect = held !== null && held !== selected;
	if (options.length > 1) {
		return (
			<StepSlider
				end={end}
				label={t("input.runSettings.thinking")}
				labelAttrs={{ "data-thinking-label": true }}
				onChange={select}
				optionAttr="data-thinking-option"
				options={named}
				reselect={reselect}
				rootAttrs={{ "data-thinking-level": true }}
				value={held}
				valueLabel={autoLabel}
			/>
		);
	}
	return (
		<div className="flex flex-col gap-1.5" data-thinking-level>
			<div className="flex min-w-0 items-center gap-2">
				<span data-thinking-label className="min-w-0 flex-1 text-sc-sm font-medium text-(--sc-text)" id={labelId}>
					{t("input.runSettings.thinking")}
				</span>
				{end}
			</div>
			<SegmentedChoice
				aria-labelledby={labelId}
				className="w-full"
				fit="auto"
				onChange={select}
				optionAttr="data-thinking-option"
				reselect={reselect}
				options={named}
				value={held}
			/>
		</div>
	);
}

/** The faster tiers' glyphs, as the Run sheet draws them. */
const ICONS = { fast: Zap, ultrafast: Gauge } as const;
const TIER_NAME = { fast: "input.runSettings.fast", ultrafast: "input.runSettings.ultrafast" } as const;

/**
 * One icon toggle per faster tier in `options`: the tier that is on is pressed (accent wash, a filled Zap), and
 * pressing it again picks Standard. `label` leads each toggle's name where several rows carry them (a role);
 * `inactive` says the tier that is on is one this model does not serve.
 */
export function SpeedToggles({
	options,
	value,
	onChange,
	optionAttr,
	label,
	disabled,
	inactive,
}: {
	options: readonly SpeedMode[];
	value: SpeedMode;
	onChange: (next: SpeedMode) => void;
	optionAttr: `data-${string}`;
	label?: string;
	disabled?: boolean;
	inactive?: boolean;
}) {
	const t = useT();
	return (
		<>
			{options.map(mode => {
				if (mode === "standard") return null;
				const Icon = ICONS[mode];
				const on = value === mode;
				const idle = on && inactive;
				return (
					<IconButton
						className={idle ? "[&>svg]:opacity-50" : undefined}
						data-speed-inactive={idle || undefined}
						disabled={disabled}
						icon={<Icon fill={on && mode === "fast" ? "currentColor" : "none"} />}
						key={mode}
						label={[label, t(TIER_NAME[mode]), idle && t("input.runSettings.fastInactive")]
							.filter(Boolean)
							.join(" · ")}
						onClick={() => onChange(on ? "standard" : mode)}
						pressed={on}
						pressedTone="accent"
						size="sm"
						{...{ [optionAttr]: mode }}
					/>
				);
			})}
		</>
	);
}

/** The tiers the active model offers; empty when it has none faster than Standard. */
export function useSpeedModeOptions(): SpeedMode[] {
	const fastModeSupported = useModelStore(s => s.fastModeSupported);
	const ultrafastSupported = useModelStore(s => s.ultrafastSupported);
	const options = speedModeOptions({ fastModeSupported, ultrafastSupported });
	return options.length > 1 ? options : [];
}

/** The active model's speed toggles; a tier left on that this model does not serve is dimmed and says so in its name. */
export function SpeedModeField() {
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
	return (
		<span aria-busy={pending || undefined} className="flex shrink-0 items-center gap-0.5" data-speed-mode={current}>
			<SpeedToggles
				inactive={current !== "standard" && !fastModeActive}
				onChange={select}
				optionAttr="data-speed-option"
				options={options}
				value={current}
			/>
		</span>
	);
}

/** The chip, tooltip and accessible name all follow the latest resolved effort. */
export function useThinkingName(): string {
	const t = useT();
	const thinking = useThinkingSelector();
	const picked = useModelStore(pickerEffort);
	const autoLabel = useAutoEffortLabel(t);
	const available = useModelStore(pickerLevels);
	const nativeBackend = useModelStore(pickerNative);
	if (available.length === 0) return t("input.thinking.name.off");
	// A provider CLI's lane with no level picked runs at its CLI's default, never "off" (see ThinkingLevelField).
	if (nativeBackend && available.length < 2 && !(picked && (available as readonly string[]).includes(picked)))
		return t("input.thinking.name.default");
	return autoLabel ?? effortLabel(t, thinking);
}

/** The speed tiers that are on: what the Run chip shows as a glyph and spells in its name. */
export function useSpeedState() {
	return {
		fast: useModelStore(s => s.fastModeEnabled),
		ultrafast: useModelStore(s => s.ultrafastEnabled),
		slow: useModelStore(s => s.slowModeEnabled),
	};
}
