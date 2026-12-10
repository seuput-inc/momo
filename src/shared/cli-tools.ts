/**
 * The provider CLIs Momo's CLI accounts run (`claude`, `codex`, `agy`), installed when missing and kept current by
 * the core (`native/momo/crates/agent/src/agent/cli_manager`). A missing CLI is installed from its vendor's official
 * standalone build into Momo's data folder when a sign-in, a session, a model refresh or the Install button needs it;
 * "Keep tools up to date" (`toolsAutoUpdate`) lets the core check and update them in the background. An update never
 * replaces files under a running session: a managed copy gets a new version folder, and a CLI's own updater on the
 * person's copy waits until its sessions end.
 *
 * The page shows this state and asks for actions by CLI id; it never names a command or a path. A paired computer's
 * CLIs are read and driven the same way with its device id after the CLI (Settings › Updates & about lists every
 * computer). Kept dependency-free.
 */

/** Display order (the core's `MANAGED`). */
export const CLI_TOOL_IDS = ["claude_code", "codex", "antigravity"] as const;
export type CliToolKind = (typeof CLI_TOOL_IDS)[number];

export function isCliToolKind(value: unknown): value is CliToolKind {
	return typeof value === "string" && (CLI_TOOL_IDS as readonly string[]).includes(value);
}

/** Product names: never translated. */
export const CLI_TOOL_LABELS: Record<CliToolKind, string> = {
	claude_code: "Claude Code",
	codex: "Codex CLI",
	antigravity: "Antigravity CLI",
};

/**
 * - `idle`: not looked at yet in this launch.
 * - `missing`: not installed (it is installed when something needs it, or with Install).
 * - `update_available`: a newer version exists and nothing updates it on its own.
 * - `deferred_in_use`: a newer version waits until no session of this CLI runs.
 */
export const CLI_TOOL_PHASES = [
	"idle",
	"missing",
	"checking",
	"installing",
	"updating",
	"up_to_date",
	"update_available",
	"deferred_in_use",
	"error",
] as const;
export type CliToolPhase = (typeof CLI_TOOL_PHASES)[number];

/** `managed`: Momo's copy in its data folder. `system`: the person's own (PATH, Homebrew, npm…). */
export type CliToolSource = "managed" | "system";

export interface CliToolStatus {
	cli: CliToolKind;
	binary: string;
	phase: CliToolPhase;
	installed: boolean;
	version: string | null;
	latest: string | null;
	source: CliToolSource | null;
	/** The step under way (English, from the core). */
	message: string | null;
	error: string | null;
	received: number | null;
	total: number | null;
	activeSessions: number;
	checkedAt: number | null;
	/** The vendor publishes an unattended build for this computer. */
	installable: boolean;
	downloadPage: string;
}

export interface CliToolsState {
	/** "Keep tools up to date" (`toolsAutoUpdate`). */
	autoUpdate: boolean;
	tools: CliToolStatus[];
}

/** What a page asks of a computer's CLIs (`cli-tools:install|check|update`, `host.cliTools.run`). */
export const CLI_TOOL_ACTIONS = ["install", "check", "update"] as const;
export type CliToolAction = (typeof CLI_TOOL_ACTIONS)[number];

export function cliToolBusy(phase: CliToolPhase): boolean {
	return phase === "checking" || phase === "installing" || phase === "updating";
}

/** The CLI an account backend runs, if it is one of these. */
export function cliToolForBackend(backend: { kind: string; provider?: string }): CliToolKind | null {
	return backend.kind === "provider_cli" && isCliToolKind(backend.provider) ? backend.provider : null;
}
