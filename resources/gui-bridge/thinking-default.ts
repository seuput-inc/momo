/**
 * Momo's runtime-override defaults wired to stock omp (rules, values and the
 * list: thinking-default-core.ts): `defaultThinkingLevel` = auto, the auto
 * classifier's ceiling `providers.autoThinkingMaxEffort` = max, goal continuation
 * over RPC, and the stock features Momo turns on (token usage, LSP diagnostics
 * on edit, format on write, ast_grep, the advisor).
 * Stock Setting.pinDefault can only pin its schema's high/xhigh defaults; GUI auto/max
 * requires a runtime override so CLI defaults and explicit user configuration stay untouched.
 *
 * Timing: stock `main.ts` initializes Settings, then loads the `-e` extensions
 * (index.ts awaits `applyGuiThinkingDefault` inside the factory), and only then
 * calls createAgentSession, whose initial pick (`sdk.ts` pickInitialThinkingLevel)
 * falls back to `defaultThinkingLevel`. The first session therefore already
 * starts on `auto`, and so do `new_session` (keeps the configured selection),
 * `switch_session` into a transcript without a thinking entry, and subagents
 * (`task/executor.ts` createSubagentSettings snapshots the parent's effective
 * default unless the agent definition or the caller picks a level). The
 * ceiling is read per classification (`auto-thinking/classifier.ts`), so it
 * applies to every auto turn of the process. Tool sets (ast_grep) and the
 * advisor are built by createAgentSession and read their settings there.
 * `applyProtocolDefaults("rpc")` (stock main.ts) pinned `advisor.enabled` off, and main.ts overrode
 * `launch.persist` on for every non-interactive host (omp 18.18.9), before the extensions load; the
 * override here replaces both (`STOCK_HOST_VALUES`). `launch/services.ts` reads `launch.persist` from the
 * session's settings at every service start.
 * Not held, because stock reads them before the extensions load or only the
 * terminal UI reads them: `telemetry.otlpExportEnabled` (main.ts
 * initTelemetryExport), `display.showTurnTime` and `read.toolResultPreview` (TUI renderers).
 *
 * Stock's settings registry loads where a default is read or held: settings.ts imports this module, and a static
 * import would tie every settings action to the registry at link time.
 */
import type { ExtensionAPI } from "@oh-my-pi/pi-coding-agent";
import {
	applyThinkingDefault,
	asThinkingDefaultSetting,
	configuredIn,
	GUI_THINKING_DEFAULTS,
	NATIVE_DEFAULTS,
	noteComputerUseFallback,
	refreshThinkingDefault,
	releaseThinkingDefault,
	settleThinkingDefault,
	type ThinkingDefaultSetting,
} from "./thinking-default-core";

/** The persisted layers stock exposes (config.yml, project config). */
interface PersistedLayers {
	getGlobalSettings?(): unknown;
	getProjectSettings?(): unknown;
}

/** Per held id this omp cannot serve: why it stays at stock's value (Settings shows it as a note). */
const unavailable: Record<string, string> = {};

/** The held defaults this omp could not take up, as setting id → note code (settings.ts adds it to the schema). */
export function heldDefaultNotes(): Readonly<Record<string, string>> {
	return unavailable;
}

/** The setting ids Momo holds a default for on this omp. */
function heldIds(): string[] {
	return Object.keys(GUI_THINKING_DEFAULTS).filter(id => unavailable[id] === undefined);
}

/** The handles this omp has for Momo's defaults (a missing one is skipped). */
async function handles(): Promise<ThinkingDefaultSetting[]> {
	const { lookup } = await import("./omp/pi-coding-agent/config/registry");
	return heldIds().flatMap(id => {
		const setting = asThinkingDefaultSetting(lookup(id));
		return setting ? [setting] : [];
	});
}

/** The layers' persisted view of one setting (config.yml, project config). */
function persistedIn(layers: PersistedLayers, setting: ThinkingDefaultSetting): boolean {
	return (
		configuredIn(layers.getGlobalSettings?.(), setting.segments) ||
		configuredIn(layers.getProjectSettings?.(), setting.segments)
	);
}

/** Feature-detect the native addon behind a held default: a vanished export keeps stock's value. */
async function detectNatives(pi: ExtensionAPI): Promise<void> {
	// Dynamic on purpose: the addon is a per-platform package, and a failed load must degrade to stock's value.
	const natives: Record<string, unknown> | undefined = await import("./omp/pi-natives").catch(() => undefined);
	for (const [id, member] of Object.entries(NATIVE_DEFAULTS)) {
		if (typeof natives?.[member] === "function") continue;
		unavailable[id] = "native";
		pi.logger.warn("gui-bridge: native addon lacks a feature Momo's default needs", { setting: id, member });
	}
}

// Only fill an unconfigured stock setting. In particular the bot owner's CLI choice, project
// policy and explicit stock configuration win. Never grant Full Access from an environment value.
const approvalDefaults = new WeakSet<object>();

async function applyApprovalDefault(scope: object): Promise<void> {
	const mode = process.env.MOMO_APPROVAL_MODE;
	if (mode !== "write" && mode !== "always-ask" && mode !== "always-ask-cached") return;
	const { lookup } = await import("./omp/pi-coding-agent/config/registry");
	const setting = asThinkingDefaultSetting(lookup("tools.approvalMode"));
	if (!setting || setting.isConfigured(scope)) return;
	setting.override(scope, mode);
	approvalDefaults.add(scope);
}

/** Before the first session: hold Momo's defaults on the process Settings unless a layer sets them. */
export async function applyGuiThinkingDefault(pi: ExtensionAPI): Promise<void> {
	await detectNatives(pi);
	const settings = await handles();
	if (settings.length < heldIds().length) {
		pi.logger.warn("gui-bridge: this omp cannot hold every Momo default", {
			held: settings.map(setting => setting.id),
		});
	}
	const scope = pi.pi.Settings.instance;
	await applyApprovalDefault(scope);
	for (const setting of settings) applyThinkingDefault(setting, scope, persistedIn(scope, setting));
}

/** Re-check against config.yml and the project config (Settings reads and writes call this). */
export async function syncThinkingDefault(scope: object): Promise<void> {
	const layers = scope as PersistedLayers;
	for (const setting of await handles()) settleThinkingDefault(setting, scope, persistedIn(layers, setting));
}

/** A Settings write of `settingId` is the user's choice: drop the default under it first. */
export async function releaseThinkingDefaultFor(settingId: string, scope: object): Promise<void> {
	const approval = settingId === "tools.approvalMode" && approvalDefaults.delete(scope);
	if (!approval && !(settingId in GUI_THINKING_DEFAULTS)) return;
	const { lookup } = await import("./omp/pi-coding-agent/config/registry");
	const setting = asThinkingDefaultSetting(lookup(settingId));
	if (approval) setting?.clearOverride(scope);
	else if (setting) releaseThinkingDefault(setting, scope);
}

/**
 * This omp's agent-desktop engine could not serve it (modes/computer-use.ts): hold the built-in `computer` prelude on,
 * for this process only. Stock's own `computer.enabled` listener then reconciles the live prelude. A value the user
 * set in config.yml or a project config (or `/computer off`) stays as it is.
 */
export async function holdBuiltinComputerPrelude(scope: object): Promise<void> {
	noteComputerUseFallback();
	const { lookup } = await import("./omp/pi-coding-agent/config/registry");
	const setting = asThinkingDefaultSetting(lookup("computer.enabled"));
	if (setting) refreshThinkingDefault(setting, scope, persistedIn(scope as PersistedLayers, setting));
}
