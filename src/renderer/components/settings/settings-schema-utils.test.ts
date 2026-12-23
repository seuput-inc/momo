import { execFile } from "node:child_process";
import { existsSync } from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { promisify } from "node:util";
import { beforeAll, describe, expect, it } from "vitest";
import { bunBin } from "../../../../scripts/test-bun";
import type { SettingEntry } from "../../../shared/rpc-types";
import { conditionParent, isSettingSupportedInGui, isSettingVisible } from "./settings-schema-utils";

const execFileAsync = promisify(execFile);

const stockRoot = path.join(os.homedir(), ".bun/install/global/node_modules/@oh-my-pi/pi-coding-agent");
// Gate on the exact modules evaluated below: a CI runner can carry the package
// directory without its sources, and an older omp may lay them out differently.
const stockAvailable = ["settings.ts", "settings-ui.ts", "all-settings.ts"].every(file =>
	existsSync(path.join(stockRoot, "src", "config", file)),
);

const gated = (condition: string): SettingEntry => ({
	path: "x",
	type: "boolean",
	value: false,
	default: false,
	condition,
});
/** Gates evaluated without setting values; source gates also use each entry's provenance. */
const HOST_GATES = [
	"macOS",
	"hasImageProtocol",
	"nativeRendering",
	"contextFilesExtraNotProject",
	"restrictedFoldersNotProject",
	"perCallModelAllowNotProject",
	"unpausedProvidersNotProject",
	"lspProjectConfigNotProject",
	"lspLocalBinariesNotProject",
	"lspWorkspaceDiagnosticsNotProject",
];

/**
 * Gates of stock's own memory and plan-mode settings, which Momo does not list (ai-memory replaced the first; plan
 * mode was removed), so it has no rule for them.
 */
const UNLISTED_GATES = [
	"hindsightActive",
	"mnemopiActive",
	"autolearnActive",
	"planModeEnabled",
	"planAutosaveEnabled",
];
/** Each settings-backed gate with the value combinations that flip it. */
const CASES: Record<string, Record<string, unknown>[]> = {
	advisorEnabled: [{ "advisor.enabled": true }, { "advisor.enabled": false }],
	spotlightEnabled: [{ "spotlight.experiment.enabled": true }, { "spotlight.experiment.enabled": false }],
	autoThinkingActive: [{ defaultThinkingLevel: "auto" }, { defaultThinkingLevel: "high" }],
	usageAwareFallbackEnabled: [{ "retry.usageAwareFallback": true }, { "retry.usageAwareFallback": false }],
	vimModeEnabled: [{ "tui.vimMode": true }, { "tui.vimMode": false }],
	composerPredictionsEnabled: [{ "composer.predictions": true }, { "composer.predictions": false }],
	usageLinesShown: [{ "display.usage.enabled": true }, { "display.usage.enabled": false }],
	requestUsageShown: [
		{ "display.usage.enabled": true, "display.usage.items": ["turn.time", "request.cost"] },
		{ "display.usage.enabled": true, "display.usage.items": ["turn.time"] },
		{ "display.usage.enabled": false, "display.usage.items": ["request.cost"] },
	],
};

interface StockConditions {
	/** Every condition name a registered setting declares. */
	names: string[];
	/** Stock's verdict per CASES entry, in order. */
	results: Record<string, boolean[]>;
}

async function stockConditions(): Promise<StockConditions> {
	// Stock reads Bun-native modules and its global settings instance; evaluate it asynchronously in Bun so
	// transpiling stock's config graph under Linux CI load neither blocks the Vitest worker thread nor trips the
	// default 10 s hook timeout.
	const { stdout } = await execFileAsync(
		bunBin(),
		[
			"--eval",
			`
		const fs = await import("node:fs");
		const os = await import("node:os");
		const path = await import("node:path");
		const root = ${JSON.stringify(stockRoot)};
		const [{ Settings, resetSettingsForTest }, { createSettingsHost }, { orderedSettings }] = await Promise.all([
			import(root + "/src/config/settings.ts"),
			import(root + "/src/config/settings-ui.ts"),
			import(root + "/src/config/all-settings.ts"),
		]);
		const dir = fs.mkdtempSync(path.join(os.tmpdir(), "omp-conditions-"));
		try {
			const nameOf = new Map(orderedSettings().map(setting => [setting.id, setting.ui?.condition]));
			const gates = new Map();
			for (const entry of createSettingsHost().entries) {
				const name = nameOf.get(entry.path);
				if (name && entry.condition && !gates.has(name)) gates.set(name, entry.condition);
			}
			const results = {};
			for (const [name, cases] of Object.entries(${JSON.stringify(CASES)})) {
				// The floor has no display.usage settings and predates Spotlight's model gate.
				if (!gates.has(name)) continue;
				results[name] = [];
				for (const overrides of cases) {
					resetSettingsForTest();
					await Settings.init({ inMemory: true, agentDir: dir, cwd: dir, overrides });
					results[name].push(gates.get(name)?.() ?? null);
				}
			}
			// Check the declarations themselves, even if stock no longer wires a predicate into the host.
			console.log(JSON.stringify({ names: [...new Set([...nameOf.values()].filter(Boolean))], results }));
		} finally {
			fs.rmSync(dir, { recursive: true, force: true });
		}
	`,
		],
		{ encoding: "utf8", timeout: 55_000, maxBuffer: 4 * 1024 * 1024 },
	);
	return JSON.parse(stdout) as StockConditions;
}

describe.skipIf(!stockAvailable)("settings condition gates against installed stock", () => {
	// A skipped describe still runs its body while collecting; only hooks and tests are skipped.
	let stock: StockConditions = { names: [], results: {} };
	beforeAll(async () => {
		stock = await stockConditions();
	}, 60_000);

	it("covers every stock condition as a settings-backed gate or a host gate", () => {
		expect(stock.names).toContain("advisorEnabled");
		expect(
			stock.names.filter(
				name => !HOST_GATES.includes(name) && !UNLISTED_GATES.includes(name) && !Object.hasOwn(CASES, name),
			),
		).toEqual([]);
	});

	it.each(Object.keys(CASES))("evaluates %s like stock", name => {
		const cases = CASES[name] ?? [];
		const gui = cases.map(values => isSettingVisible(gated(name), values));
		// Every case starts with a visible row, followed by its inactive variants, even on an older stock.
		expect(gui).toEqual(cases.map((_, i) => i === 0));
		if (stock.names.includes(name)) expect(gui).toEqual(stock.results[name]);
		expect(conditionParent(name)).toBeDefined();
	});

	it("keeps host gates visible", () => {
		for (const name of HOST_GATES) {
			expect(isSettingVisible(gated(name), {})).toBe(true);
		}
	});
});

describe("stock settings in Momo", () => {
	it.each(["composer.bar", "display.requestStatusDelaySeconds", "steeringTarget", "paste.autoFileThreshold"])(
		"omits %s because only Tern or the terminal handles it",
		path => expect(isSettingSupportedInGui({ path })).toBe(false),
	);

	it("keeps session settings from the appearance tab and links Spotlight to its switch", () => {
		expect(isSettingSupportedInGui({ path: "images.evictionStep", tab: "appearance" })).toBe(true);
		expect(conditionParent("spotlightEnabled")).toBe("spotlight.experiment.enabled");
	});
});

describe("project-supplied global editors", () => {
	it.each([
		"contextFilesExtraNotProject",
		"restrictedFoldersNotProject",
		"perCallModelAllowNotProject",
		"unpausedProvidersNotProject",
		"lspProjectConfigNotProject",
		"lspLocalBinariesNotProject",
		"lspWorkspaceDiagnosticsNotProject",
	])("does not promote a project list through %s", condition => {
		const entry: SettingEntry = {
			...gated(condition),
			provenance: { layers: ["project"] },
		};
		expect(isSettingVisible(entry, {})).toBe(false);
		expect(isSettingVisible({ ...entry, provenance: { layers: ["global"] } }, {})).toBe(true);
		expect(isSettingVisible({ ...entry, provenance: { layers: [] } }, {})).toBe(true);
	});
});
