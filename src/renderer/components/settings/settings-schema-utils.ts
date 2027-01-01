/** Settings schema helpers: condition-gated visibility and GUI support. */

import type { SettingEntry } from "../../../shared/rpc-types";
import { GUI_DISPLAY_LEGACY_PATHS } from "../../lib/display-preferences";

/**
 * Renderer counterpart of stock's private `CONDITIONS` table
 * (pi-coding-agent config/settings-ui.ts): the settings-backed visibility
 * gates a schema entry names in `condition`. Stock evaluates them against its
 * global settings instance, so the GUI re-evaluates them against its live
 * values; settings-schema-utils.test.ts pins each one to stock. `parent` is
 * the setting that opens the gate (the inactive row's "Configure" link).
 * Project-source gates use schema provenance so a disregarded project list is
 * never promoted through a global editor. Host gates remain visible.
 */
const SETTING_CONDITIONS: Record<string, { parent: string; visible: (values: Record<string, unknown>) => boolean }> = {
	advisorEnabled: { parent: "advisor.enabled", visible: values => values["advisor.enabled"] === true },
	spotlightEnabled: {
		parent: "spotlight.experiment.enabled",
		visible: values => values["spotlight.experiment.enabled"] === true,
	},
	autoThinkingActive: {
		parent: "defaultThinkingLevel",
		visible: values => values.defaultThinkingLevel === "auto",
	},
	usageAwareFallbackEnabled: {
		parent: "retry.usageAwareFallback",
		visible: values => values["retry.usageAwareFallback"] === true,
	},
	vimModeEnabled: { parent: "tui.vimMode", visible: values => values["tui.vimMode"] === true },
	composerPredictionsEnabled: {
		parent: "composer.predictions",
		visible: values => values["composer.predictions"] === true,
	},
	usageLinesShown: {
		parent: "display.usage.enabled",
		visible: values => values["display.usage.enabled"] === true,
	},
	// Stock's `showsUsage(usageItems(s), "request")`: a `request.*` usage item while usage lines are on.
	requestUsageShown: {
		parent: "display.usage.items",
		visible: values => {
			const items = values["display.usage.items"];
			return (
				values["display.usage.enabled"] === true &&
				Array.isArray(items) &&
				items.some(item => typeof item === "string" && item.startsWith("request."))
			);
		},
	},
};

const PROJECT_SOURCE_GATES: Readonly<Record<string, true>> = {
	contextFilesExtraNotProject: true,
	restrictedFoldersNotProject: true,
	perCallModelAllowNotProject: true,
	unpausedProvidersNotProject: true,
	textToolCallsNotProject: true,
	lspProjectConfigNotProject: true,
	lspLocalBinariesNotProject: true,
	lspWorkspaceDiagnosticsNotProject: true,
};

/** Match stock's value and source gates; host-only conditions stay visible. */
export function isSettingVisible(entry: SettingEntry, values: Record<string, unknown>): boolean {
	if (entry.condition === undefined) return true;
	if (Object.hasOwn(PROJECT_SOURCE_GATES, entry.condition)) return !entry.provenance?.layers.includes("project");
	return SETTING_CONDITIONS[entry.condition]?.visible(values) ?? true;
}

/** The setting that enables a condition gate, for linking an inactive row to it. */
export function conditionParent(condition: string | undefined): string | undefined {
	return condition === undefined ? undefined : SETTING_CONDITIONS[condition]?.parent;
}

/** Terminal display settings and equivalents owned by GUI preferences. */
const TERMINAL_DISPLAY_SETTINGS = new Set([
	...GUI_DISPLAY_LEGACY_PATHS,
	// Stock may still advertise its terminal alerts in get_settings_schema.
	"ask.notify",
	"completion.notify",
	"error.notify",
	"pty.notify",
	"tui.resizeScrollback",
	"statusLine.preset",
	"display.showTurnTime",
	"theme.dark",
	"theme.light",
	"tui.tight",
	"colorBlindMode",
	"spelling.typoDetection",
	"spelling.autocomplete",
	"spelling.autocorrect",
	// Vim mode's indicator, start mode, typed-command display and clipboard yanks act only in the TUI composer and
	// status line (stock: interactive-mode, ui/composer); an rpc-ui session builds neither. Keeping the schema rows
	// out of the GUI prevents controls that can never affect this renderer from being advertised under a gate.
	"tui.vimModeDisplay",
	"tui.vimShowCommand",
	"tui.vimStartMode",
	"tui.vimYankToClipboard",
	"tui.mouse",
	"tui.maxInlineImageColumns",
	"tui.maxInlineImageRows",
	"tui.maxInlineImages",
	"statusLine.leftSegments",
	"statusLine.rightSegments",
	"statusLine.segmentOptions",
	// omp 18.17 settings only the TUI acts on: pi-tui's repaint ceiling, spinner clock, motion preset, Markdown
	// palette and bash visualization, the background self-update an interactive launch alone runs, and extension
	// transcript presenters only interactive-mode applies. An rpc-ui session builds none of them.
	"tui.maxFps",
	"tui.spinnerInterval",
	"tui.motion",
	"tui.colorfulMarkdown",
	"display.shellVisualization",
	"update.auto",
	"extensionRenderers.transcriptPresenters",
	// Tern builds its own composer bar. Only stock interactive-mode and its input controller read
	// the request status delay, mid-turn Enter target and automatic paste-to-file threshold.
	"composer.bar",
	"display.requestStatusDelaySeconds",
	"steeringTarget",
	"paste.autoFileThreshold",
]);

/**
 * Stock's own memory backends (`memory.backend`, `memories.*`, mnemopi, hindsight, sharpshooter, autolearn: the
 * schema's `memory` tab) are not offered: ai-memory is Momo's memory (Settings › Memory (ai-memory)). Nor are
 * stock's plan-mode settings (`plan.*`): Momo has no plan mode (removed 27 Nov 2026).
 */
const STOCK_UNLISTED_PATH = /^(memory|memories|mnemopi|hindsight|sharpshooter|autolearn|plan)\./;

export function isSettingSupportedInGui(entry: { path?: string; tab?: string; tuiOnly?: boolean }): boolean {
	if (entry.tuiOnly === true || TERMINAL_DISPLAY_SETTINGS.has(entry.path ?? "")) return false;
	return entry.tab !== "memory" && !STOCK_UNLISTED_PATH.test(entry.path ?? "");
}

export function isSettingVisibleInGui(entry: SettingEntry, values: Record<string, unknown>): boolean {
	return isSettingSupportedInGui(entry) && isSettingVisible(entry, values);
}
