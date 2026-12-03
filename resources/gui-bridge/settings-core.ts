/**
 * The words Settings shows for one stock setting (an `orderedSettings()` entry of config/all-settings): label,
 * description, tab, group and options, with stock's fallbacks (no `ui.label` reads as the id, no `ui.options` as the
 * enum values). No omp imports: settings.ts builds the live schema with it and scripts/omp-bump/stock-facts.ts reads
 * a stock tree's words with it, so the Korean completeness check sees exactly the text the GUI shows.
 */
import { asRecord } from "./params";

/** The part of a stock setting the words come from. */
export interface StockSettingWords {
	id: string;
	enumValues?: readonly string[];
	ui?: Record<string, unknown>;
}

export interface SettingOption {
	value: string;
	label: string;
	description?: string;
}

export interface SettingText {
	label: string;
	description: string | undefined;
	tab: string | undefined;
	group: string | undefined;
	options: SettingOption[] | undefined;
}

function settingOptions(setting: StockSettingWords): SettingOption[] | undefined {
	const uiOptions = setting.ui?.options;
	if (Array.isArray(uiOptions)) {
		return uiOptions.map(raw => {
			const option = asRecord(raw);
			return {
				value: String(option.value),
				label: String(option.label ?? option.value),
				...(typeof option.description === "string" ? { description: option.description } : {}),
			};
		});
	}
	return setting.enumValues?.map(value => ({ value, label: value }));
}

export function settingText(setting: StockSettingWords): SettingText {
	const ui = setting.ui;
	return {
		label: typeof ui?.label === "string" ? ui.label : setting.id,
		description: typeof ui?.description === "string" ? ui.description : undefined,
		tab: typeof ui?.tab === "string" ? ui.tab : undefined,
		group: typeof ui?.group === "string" ? ui.group : undefined,
		options: settingOptions(setting),
	};
}

// ─── Reading values and the schema ───────────────────────────────────────────────────────────────────────────

type Rec = Record<string, unknown>;
export type SettingLayer = "global" | "project" | "overlay" | "runtime";

/** The part of a stock setting handle (`config/registry` `lookup`, `orderedSettings()`) a read uses. */
export interface StockSettingHandle extends StockSettingWords {
	segments: readonly string[];
	type: string;
	default: unknown;
	isCredential?: boolean;
	definition?: Rec;
	get(scope: unknown): unknown;
}

/** The members of stock's `Settings` a read of the layers uses. */
export interface SettingsLayers {
	getProvenance?(setting: unknown): string;
	overlayLayers?(): { global: Rec; overrides: Rec };
}

export function byPath(root: Rec | undefined, segments: readonly string[]): unknown {
	let cursor: unknown = root;
	for (const segment of segments) {
		if (typeof cursor !== "object" || cursor === null) return undefined;
		cursor = (cursor as Rec)[segment];
	}
	return cursor;
}

/**
 * Stock omp only reports the winning layer (`getProvenance`), so the full layer list is rebuilt from the instance's
 * own global/runtime layers (`overlayLayers`) plus the winning project/overlay layer. A live session's settings
 * (the bridge) and a folder's read-only settings (the stock helper) read the same way.
 */
export function provenanceReader(settings: SettingsLayers, globalPath: string) {
	const own = typeof settings.overlayLayers === "function" ? settings.overlayLayers() : undefined;
	return (setting: StockSettingHandle) => {
		const present = new Set<SettingLayer>();
		const globalValue = byPath(own?.global, setting.segments);
		if (globalValue !== undefined && globalValue !== null) present.add("global");
		if (byPath(own?.overrides, setting.segments) !== undefined) present.add("runtime");
		const winner = settings.getProvenance?.(setting);
		if (winner === "global" || winner === "project" || winner === "overlay" || winner === "runtime") {
			present.add(winner);
		}
		const layers = (["global", "project", "overlay", "runtime"] as const).filter(layer => present.has(layer));
		return present.has("global") ? { layers, globalValue, globalPath } : { layers };
	};
}

/** Stock's settings registry and pages, as `settingsSchema` reads them. */
export interface StockSettingsCatalog {
	orderedSettings(): readonly StockSettingHandle[];
	SETTING_TABS: readonly string[];
	TAB_GROUPS: Readonly<Record<string, readonly string[]>>;
	SETTINGS_PAGES: Readonly<Record<string, { label: string }>>;
}

/** `get_settings_schema`'s answer over `settings` (a live session's, or a folder's read-only ones). */
export function settingsSchemaOf(
	catalog: StockSettingsCatalog,
	settings: SettingsLayers,
	globalPath: string,
	notes: Readonly<Record<string, string>>,
) {
	const provenance = provenanceReader(settings, globalPath);
	const entries = catalog.orderedSettings().map(setting => {
		const ui = setting.ui;
		const definition = setting.definition ?? {};
		return {
			path: setting.id,
			type: setting.type,
			value: setting.get(settings),
			provenance: provenance(setting),
			default: setting.default,
			...settingText(setting),
			secret: setting.isCredential === true,
			advanced: !ui,
			condition: typeof ui?.condition === "string" ? ui.condition : undefined,
			ordered: ui?.ordered === true ? true : undefined,
			tuiOnly: definition.tuiOnly === true ? true : undefined,
			restartRequired: definition.restartRequired === true ? true : undefined,
			// Momo would hold a default here but this omp cannot serve it (thinking-default.ts).
			note: notes[setting.id],
		};
	});
	const tabs = catalog.SETTING_TABS.map(tab => ({
		id: tab,
		label: catalog.SETTINGS_PAGES[tab]?.label ?? tab,
		groups: [...(catalog.TAB_GROUPS[tab] ?? [])],
	}));
	return { entries, tabs };
}

/** `get_settings`' values and provenance of `ids` over `settings`. */
export function settingValuesOf(
	ids: readonly string[],
	lookup: (id: string) => StockSettingHandle | undefined,
	settings: SettingsLayers,
	globalPath: string,
) {
	const provenance = provenanceReader(settings, globalPath);
	const values: Rec = {};
	const provenances: Rec = {};
	for (const id of ids) {
		const setting = lookup(id);
		if (!setting) continue;
		values[id] = setting.get(settings);
		provenances[id] = provenance(setting);
	}
	return { values, provenance: provenances };
}
