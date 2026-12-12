import { OUTPUT_STYLE_IDS } from "../../../resources/gui-bridge/modes/output-style-contracts";
import { nativeDeleteTargetOf } from "../../shared/native-session";
import type { AvailableCommand, CopyTarget, RpcResponse } from "../../shared/rpc-types";
import type { TerminalCommand } from "../../shared/terminal-commands";
import { botHomeName } from "../hooks/use-bot-home-name";
import { hydrateSession, hydrateTabSession } from "../hooks/use-rpc-events";
import { newSessionNow } from "../hooks/use-session-switch";
import { useBotsStore } from "../stores/bots";
import { openHandoffDialog } from "../stores/fork-handoff";
import { useModelStore } from "../stores/model";
import { useOutputStyleStore } from "../stores/output-style";
import { refreshPluginUi } from "../stores/plugin-ui";
import { type SessionStore, useSessionStore } from "../stores/session";
import {
	activeTabCommand,
	focusedSessionRuntime,
	sessionRuntime,
	sessionRuntimeStore,
	withSessionRuntime,
} from "../stores/session-runtime-context";
import { useSettingsStore } from "../stores/settings";
import { askSidebar } from "../stores/sidebar-request";
import { useTabsStore } from "../stores/tabs";
import { toast, toastError } from "../stores/toast";
import { useTodoStore } from "../stores/todo";
import { type AgentsTab, type DockCardId, type InsightsStatsScope, type InsightsTab, useUiStore } from "../stores/ui";
import { checkForUpdatesInPlace } from "../stores/updater";
import type { CommandGuard } from "./command-search";
import { requestComposerAction } from "./composer-actions";
import { readDisplayPreference, setDisplayPreference } from "./display-preferences";
import { exportSessionHtml } from "./export-session";
import { copyText } from "./format";
import { translate } from "./i18n";
import { actionKbd, type KeymapActionId, type KeymapOverrides } from "./keymap";
import {
	abortActiveTurn,
	clearSessionContext,
	restoreQueuedMessages,
	retryLastTurn as retryLastTurnShared,
	runManualMaintenance,
} from "./messages";
import {
	capturePluginActivationOrigin,
	handlePluginActivation,
	isPluginActivationOriginActive,
} from "./plugin-activation";
import { runInTerminal } from "./run-in-terminal";
import { closeActiveTab, closeOtherTabs } from "./tab-close";
import { createTabRpc, type TabRpc } from "./tab-rpc";
import { copyTodosToClipboard, dumpTranscriptToClipboard, exportTodos, importTodosFromFile } from "./transcript-copy";
import { focusWorkBoard } from "./work-board-focus";
import {
	addWorkspaceDirectory,
	moveSessionTo,
	pickFocusedTabDirectory,
	selectFocusedTabProject,
} from "./workspace-dirs";

/**
 * Declarative command registry: maps every known slash command to a typed
 * UI affordance so the GUI can present them as first-class menu actions
 * instead of injecting "/command" text into the composer.
 *
 * Affordance kinds:
 * - `action`      — fire an RPC command or store action immediately
 * - `toggle`      — boolean state toggle with live on/off status
 * - `picker`      — open a picker dialog (model, thinking level)
 * - `window`      — open a dedicated window (usage, providers, settings)
 * - `submenu`     — expand into subcommands (mcp, marketplace, security…)
 * - `prompt`      — send the command text as a prompt (text-mode fallback)
 * - `unavailable` — non-text command lacking a native GUI affordance
 */

/**
 * `action` and `prompt` carry `argUsage` when the command needs user text
 * before it can run: the palette has no argument entry, so those rows hand the
 * command back to the composer instead of dispatching it argument-less.
 */
export type CommandAffordance =
	| { kind: "action"; run: (args?: string) => unknown; status?: string; argUsage?: string }
	| { kind: "toggle"; get: () => boolean; set: (enabled: boolean) => unknown }
	| { kind: "picker"; open: () => void }
	| { kind: "window"; open: () => void }
	| { kind: "submenu"; items: CommandMenuItem[] }
	| { kind: "prompt"; text: string; argUsage?: string }
	| { kind: "unavailable"; reason: string };

export interface CommandMenuItem {
	name: string;
	label: string;
	description?: string;
	category: CommandCategory;
	affordance: CommandAffordance;
	shortcut?: string;
	aliases?: string[];
	/**
	 * Starts a turn or destroys state. The palette never runs it from Enter on
	 * a partial match (see `commandGuard` / `enterNeedsConfirm`).
	 */
	guard?: CommandGuard;
	/**
	 * A typed `/mcp <verb>` runs its `action`/`window` affordance (composer-submit); this one is still sent as text
	 * because stock's own reply (a listing in the transcript) is what the person typed it for.
	 */
	typedAsPrompt?: boolean;
}

/** Palette sections, in display order (design spec §2 IA). */
export const COMMAND_CATEGORIES = [
	"session",
	"agents",
	"bots",
	"insights",
	"model",
	"providers",
	"context",
	"modes",
	"tools",
	"panel",
	"workspace",
	"extensions",
	"settings",
	"help",
	"other",
] as const;

export type CommandCategory = (typeof COMMAND_CATEGORIES)[number];

/**
 * Effective Enter guard: the item's own, else a dispatched prompt (no
 * argument to fill in) is turn-starting — it sends text to the agent.
 */
export function commandGuard(item: CommandMenuItem): CommandGuard | undefined {
	if (item.guard) return item.guard;
	return item.affordance.kind === "prompt" && !item.affordance.argUsage ? "turn" : undefined;
}

export interface CommandRegistryContext {
	/**
	 * Translator for built-in labels/descriptions. Components pass their
	 * reactive `useT()` so the memoized menu rebuilds on locale switch;
	 * non-component callers pass the module-scope `translate()`.
	 */
	t: (key: string, params?: Record<string, string | number>) => string;
	fixedTitle?: boolean;
	isStreaming: boolean;
	fastModeEnabled: boolean;
	autoCompaction: boolean;
	autoRetry: boolean;
	prewalkArmed: boolean;
	availableCommands: AvailableCommand[];
	/** The user's remapped chords; rows backed by a shortcut show the chord that fires it. */
	keymapOverrides?: KeymapOverrides;
	/** The saved terminal commands the palette offers (its tab's folder's first) and the tab they run in. */
	terminalCommands?: { tabId: string; commands: readonly TerminalCommand[] };
	openModelPicker: () => void;
	openSettings: (tab?: string) => void;
	openProviders: () => void;
	openFeedback: () => void;
	openRenameDialog: () => void;
	openSessionPicker: () => void;
	openBranchPicker: () => void;
	openSessionTree: () => void;
	openBenchmark: () => void;
	openHandoffDialog: () => void;
	openThemePicker: () => void;
	openModes: (tab?: "goal" | "autopilot") => void;
	/** Agents page (Live · Definitions · Pull requests). */
	openAgents: (tab?: AgentsTab) => void;
	/** Insights page (Stats with a This session / All sessions scope · Usage). */
	openInsights: (tab?: InsightsTab, scope?: InsightsStatsScope) => void;
	openImportDialog: () => void;
	openProviderConfig: () => void;
	/** Deep-link a center-dock card (todo): expand + flash. */
	focusDockCard: (id: DockCardId) => void;
	/** Retry the last failed turn server-side (retry RPC). */
	retryTurn: () => Promise<unknown>;
	/** Re-send the most recent user message (abortAndPrompt while streaming). */
	retryLastTurn: () => Promise<unknown>;
	/** Clone the whole session at head (true /fork) into a new session. */
	forkSession: () => Promise<unknown>;
	/** Refresh session state after a mutation (compact, fork, etc). */
	hydrateSession: () => Promise<void>;
	rpc: {
		setFastMode: (enabled: boolean) => Promise<RpcResponse>;
		setAutoCompaction: (enabled: boolean) => Promise<RpcResponse>;
		setAutoRetry: (enabled: boolean) => Promise<RpcResponse>;
		compact: (instructions?: string) => Promise<RpcResponse>;
		newSession: () => Promise<unknown>;
		setPrewalk: (enabled: boolean) => Promise<RpcResponse>;
		cycleModel: () => Promise<unknown>;
		cycleThinkingLevel: () => Promise<unknown>;
	};
}

/**
 * Commands left as kind:"prompt" forward `/cmd` text to the agent, which
 * runs the logic agent-side and replies with TUI-rendered text. Nativizing
 * them needs a dedicated RPC per command (structured result instead of text)
 * — tracked as P1: security, session delete, session pin.
 */

/** Helper to build a prompt affordance. */
const p = (text: string, argUsage?: string): CommandAffordance => ({ kind: "prompt", text, argUsage });

/**
 * Locale key stem for a command name: hyphens camelCase, spaces become dots
 * ("model cycle" → "cmd.model.cycle", "auto-compact" → "cmd.autoCompact").
 */
const keyOf = (name: string): string =>
	name.replace(/-(\w)/g, (_hyphen, ch: string) => ch.toUpperCase()).replace(/ /g, ".");

/** RPC client bound to the focused tab runtime, falling back to `window.omp.rpc`. */
const focusedRpc = (): TabRpc => {
	const runtime = focusedSessionRuntime();
	return runtime ? createTabRpc(runtime.command) : window.omp.rpc;
};

/**
 * Runtime toggle applier (mirrors SettingsWindow's apply* pattern): toast on
 * RPC failure, otherwise apply the returned state to the owning store so the
 * UI reflects the server truth immediately instead of waiting for a push.
 */
export async function runSessionCommand(
	promise: Promise<RpcResponse>,
	title: string,
	apply?: (data: unknown) => void,
): Promise<void> {
	const runtime = focusedSessionRuntime();
	const sessionId = useSessionStore.getState().sessionId;
	try {
		const res = await promise;
		if (!res.success) {
			toastError({ title, error: res });
			return;
		}
		if (!apply) return;
		if (runtime) {
			if (
				sessionRuntime(runtime.tabId) !== runtime ||
				sessionRuntimeStore<SessionStore>(runtime.tabId, "session")?.getState().sessionId !== sessionId
			)
				return;
			withSessionRuntime(runtime.tabId, () => apply(res.data));
		} else if (useSessionStore.getState().sessionId === sessionId) apply(res.data);
	} catch (cause) {
		toastError({ title, error: cause });
	}
}

/** Restart the focused tab's sidecar without interrupting an active turn. */
export async function restartSidecarFromGui(): Promise<void> {
	const runtime = focusedSessionRuntime();
	const session = runtime
		? sessionRuntimeStore<SessionStore>(runtime.tabId, "session")?.getState()
		: useSessionStore.getState();
	if (session?.isStreaming || session?.isCompacting) {
		toast({ variant: "warning", message: translate("sessionSwitch.busyBlocked") });
		return;
	}
	try {
		await window.omp.sidecar.restart({ tabId: runtime?.tabId, sessionPath: session?.sessionFile ?? undefined });
		toast({ variant: "info", message: translate("settings.launch.restarting") });
	} catch (cause) {
		toastError({ title: translate("app.actionFailed"), error: cause });
	}
}

type EntryMeta = {
	label?: string;
	/** `null` omits the description; `undefined` defaults to `t("cmd.<key>.desc")`. */
	description?: string | null;
	aliases?: string[];
	shortcut?: string;
	guard?: CommandGuard;
};

export function buildCommandMenu(ctx: CommandRegistryContext): CommandMenuItem[] {
	const { t } = ctx;
	const runtime = focusedSessionRuntime();
	const boundRpc = runtime
		? createTabRpc(runtime.command)
		: typeof window === "undefined"
			? createTabRpc(activeTabCommand)
			: window.omp.rpc;
	const ui = () => useUiStore.getState();
	const items: CommandMenuItem[] = [];
	/** Every name the menu claims: item names plus their aliases. */
	const claimed = new Set<string>();

	/** Single insertion point: the first claimant of a name (or alias) wins. */
	const add = (item: CommandMenuItem) => {
		if (claimed.has(item.name)) return;
		claimed.add(item.name);
		for (const alias of item.aliases ?? []) claimed.add(alias);
		items.push(item);
	};
	/** The chord that fires a remappable action now (the user's remap first); none when unbound. */
	const kbd = (id: KeymapActionId) => actionKbd(id, ctx.keymapOverrides) || undefined;

	const entry = (name: string, category: CommandCategory, affordance: CommandAffordance, meta?: EntryMeta) => {
		const stem = `cmd.${keyOf(name)}`;
		add({
			name,
			label: meta?.label ?? t(stem),
			...(meta?.description === null ? {} : { description: meta?.description ?? t(`${stem}.desc`) }),
			category,
			...(meta?.aliases ? { aliases: meta.aliases } : {}),
			...(meta?.shortcut ? { shortcut: meta.shortcut } : {}),
			affordance,
			...(meta?.guard ? { guard: meta.guard } : {}),
		});
	};
	const win = (name: string, category: CommandCategory, open: () => void, meta?: EntryMeta) =>
		entry(name, category, { kind: "window", open }, meta);
	const act = (
		name: string,
		category: CommandCategory,
		run: (args?: string) => unknown,
		meta?: EntryMeta & { argUsage?: string },
	) => entry(name, category, { kind: "action", run, ...(meta?.argUsage ? { argUsage: meta.argUsage } : {}) }, meta);
	const pick = (name: string, category: CommandCategory, open: () => void, meta?: EntryMeta) =>
		entry(name, category, { kind: "picker", open }, meta);
	const submenu = (name: string, category: CommandCategory, subItems: CommandMenuItem[], meta?: EntryMeta) =>
		entry(name, category, { kind: "submenu", items: subItems }, meta);
	const tog = (
		name: string,
		category: CommandCategory,
		get: () => boolean,
		set: (enabled: boolean) => unknown,
		meta?: EntryMeta,
	) => entry(name, category, { kind: "toggle", get, set }, meta);

	/** Helper to build a submenu item; the label resolves through the ctx translator. */
	const sub = (name: string, text: string, argUsage?: string, guard?: CommandGuard): CommandMenuItem => ({
		name,
		label: t(`cmd.${keyOf(name)}`),
		category: "extensions",
		affordance: p(text, argUsage),
		...(guard ? { guard } : {}),
	});

	/** Helper to build a submenu item executing a native action (RPC/store) instead of prompt text. */
	const subAction = (
		name: string,
		run: (args?: string) => unknown,
		opts?: { category?: CommandCategory; guard?: CommandGuard },
	): CommandMenuItem => ({
		name,
		label: t(`cmd.${keyOf(name)}`),
		category: opts?.category ?? "extensions",
		affordance: { kind: "action", run },
		...(opts?.guard ? { guard: opts.guard } : {}),
	});

	/** Helper to build a submenu item opening a native surface (panel/tab/dialog). */
	const subWindow = (
		name: string,
		open: () => void,
		opts?: { desc?: boolean; category?: CommandCategory; typedAsPrompt?: boolean },
	): CommandMenuItem => ({
		name,
		label: t(`cmd.${keyOf(name)}`),
		...(opts?.desc ? { description: t(`cmd.${keyOf(name)}.desc`) } : {}),
		category: opts?.category ?? "extensions",
		...(opts?.typedAsPrompt ? { typedAsPrompt: true } : {}),
		affordance: { kind: "window", open },
	});

	/** Read a single setting for status toasts; RPC failures throw for the palette to surface. */
	const readSetting = async (path: string): Promise<unknown> => {
		const res = await boundRpc.getSettings([path]);
		if (!res.success) throw new Error(res.error);
		return (res.data as { values?: Record<string, unknown> } | undefined)?.values?.[path];
	};

	/**
	 * Persist a settings mutation via the same set_setting RPC the SettingsWindow
	 * toggles use (the agent live-applies runtime keys) and toast the result.
	 */
	const writeSetting = async (path: string, value: unknown, message: string): Promise<void> => {
		const res = await boundRpc.setSetting(path, value);
		if (!res.success) throw new Error(res.error);
		toast({ variant: "success", message });
	};

	/** Block session/workspace mutations while streaming or compacting with a consistent toast. */
	const isBusy = (): boolean => {
		const { isStreaming, isCompacting } = useSessionStore.getState();
		if (!isStreaming && !isCompacting) return false;
		toast({ variant: "warning", message: t("sessionSwitch.busyBlocked") });
		return true;
	};
	const whenIdle = <T>(fn: () => T): T | undefined => (isBusy() ? undefined : fn());

	/** /advisor on|off — set_setting live-applies advisor.enabled and reports activation state. */
	const setAdvisor = async (enabled: boolean): Promise<void> => {
		const res = await boundRpc.setSetting("advisor.enabled", enabled);
		if (!res.success) throw new Error(res.error);
		const data = res.data as { advisorEnabled?: boolean; advisorActive?: boolean } | undefined;
		if (enabled && data?.advisorEnabled === true && data.advisorActive !== true) {
			toast({
				variant: "info",
				message: t("advisor.noModel"),
				action: { label: t("modelSetup.open"), run: () => ui().openModelSetup() },
				durationMs: 10_000,
			});
			return;
		}
		toast({ variant: "success", message: t(enabled ? "advisor.enabled" : "advisor.disabled") });
	};

	/**
	 * /autoclear on [delay] | off — stock's idle compaction (`compaction.idle*`),
	 * which stock's idle scheduler runs for GUI tabs (bridge idle-maintenance.ts). A delay like
	 * `10m`, `90s`, `1h` or bare seconds sets `compaction.idleTimeoutSeconds`
	 * (stock clamps it to 60–3600 s when it arms).
	 */
	const setIdleCompaction = async (enabled: boolean, args?: string): Promise<void> => {
		const delay = args?.trim();
		if (enabled && delay) {
			const match = /^(\d+)\s*(s|m|h)?$/i.exec(delay);
			if (!match) {
				toast({ variant: "warning", message: t("cmd.autoclear.badDelay", { value: delay }) });
				return;
			}
			const unit = match[2]?.toLowerCase();
			const seconds = Number(match[1]) * (unit === "h" ? 3600 : unit === "m" ? 60 : 1);
			const clamped = Math.max(60, Math.min(3600, seconds));
			const res = await boundRpc.setSetting("compaction.idleTimeoutSeconds", clamped);
			if (!res.success) throw new Error(res.error);
		}
		const res = await boundRpc.setSetting("compaction.idleEnabled", enabled);
		if (!res.success) throw new Error(res.error);
		if (!enabled) {
			toast({ variant: "success", message: t("cmd.autoclear.disabled") });
			return;
		}
		const seconds = Number(await readSetting("compaction.idleTimeoutSeconds"));
		const minutes = Math.round(Math.max(60, Math.min(3600, Number.isFinite(seconds) ? seconds : 300)) / 60);
		toast({ variant: "success", message: t("cmd.autoclear.enabled", { minutes }) });
	};

	/** /mcp enable|disable|remove|reconnect <name>; a bare invocation opens the native MCP tab. */
	const runMcpAction = async (verb: "enable" | "disable" | "reconnect" | "remove", args?: string): Promise<void> => {
		const name = args?.trim();
		if (!name) {
			ctx.openSettings("tools:mcp");
			return;
		}
		const res = await boundRpc.mcpAction(name, verb);
		if (!res.success) throw new Error(res.error);
		await ctx.hydrateSession();
		toast({ variant: "success", message: t(`mcpAction.${verb}`, { name }) });
	};

	/** /mcp reauth <name> signs in through the bridge (stock's headless /mcp cannot); a bare invocation opens the native MCP tab. */
	const runMcpReauth = async (args?: string): Promise<void> => {
		const name = args?.trim();
		if (!name) {
			ctx.openSettings("tools:mcp");
			return;
		}
		const res = await boundRpc.mcpReauth(name);
		if (!res.success) {
			if (res.code === "oauth_busy") toast({ variant: "info", message: t("mcp.reauth.busy") });
			else toastError({ title: t("mcp.reauth.failed"), error: res });
			return;
		}
		const data = res.data as { ok?: boolean; error?: string } | undefined;
		if (data?.ok === false) {
			if (data.error === "cancelled") toast({ variant: "info", message: t("mcp.reauth.cancelled") });
			else toastError({ title: t("mcp.reauth.failed"), error: data });
			return;
		}
		await ctx.hydrateSession();
		toast({ variant: "success", message: t("mcp.reauth.ok", { name }) });
	};

	/** /mcp reload rediscovers and reconnects every MCP server of this session and every live tab (stock's headless one only refreshes commands). */
	const runMcpReload = async (): Promise<void> => {
		const res = await boundRpc.mcpReload();
		if (!res.success) throw new Error(res.error);
		await ctx.hydrateSession();
		toast({ variant: "success", message: t("mcpAction.reload") });
	};

	/**
	 * /marketplace mutations via marketplace_action. Install intentionally opens
	 * Inventory so the trust confirmation is the only executable-code entry.
	 */
	const runMarketplaceAction = async (
		verb: "add" | "remove" | "update" | "uninstall" | "upgrade",
		args?: string,
	): Promise<void> => {
		const input = args?.trim() ?? "";
		if (!input && verb !== "update") {
			ctx.openSettings(verb === "uninstall" ? "tools:plugins" : "tools:marketplaces");
			return;
		}
		const origin = verb === "uninstall" || verb === "upgrade" ? capturePluginActivationOrigin() : null;
		if ((verb === "uninstall" || verb === "upgrade") && !origin) {
			throw new Error(t("pluginActivation.routePending"));
		}
		const payload: { action: typeof verb; marketplace?: string; plugin?: string; source?: string } = {
			action: verb,
		};
		if (verb === "add") payload.source = input;
		else if (verb === "remove" || verb === "update") {
			if (input) payload.marketplace = input;
		} else {
			// uninstall/upgrade address plugins as name@marketplace (TUI arg form).
			const at = input.lastIndexOf("@");
			if (at <= 0 || at === input.length - 1) throw new Error(t("marketplaceAction.badId", { id: input }));
			payload.plugin = input.slice(0, at);
			payload.marketplace = input.slice(at + 1);
		}
		const res = await boundRpc.marketplaceAction(payload);
		if (!res.success) throw new Error(res.error);
		const data = res.data as { ok?: boolean; error?: string; activation?: string } | undefined;
		if (data?.ok === false) throw new Error(data.error ?? t("marketplaceAction.failed"));
		if (origin) {
			await handlePluginActivation(
				data?.activation,
				{ pluginId: input, expected: verb === "uninstall" ? "disabled" : "enabled" },
				origin,
			);
			if (!isPluginActivationOriginActive(origin)) return;
		}
		await ctx.hydrateSession();
		toast({ variant: "success", message: t(`marketplaceAction.${verb}`, { name: input }) });
	};

	/** /plugins enable|disable <name@marketplace>; a bare invocation opens the installed-plugins tab. */
	const runPluginEnabled = async (enabled: boolean, args?: string): Promise<void> => {
		const id = args?.trim();
		if (!id) {
			ctx.openSettings("tools:plugins");
			return;
		}
		const origin = capturePluginActivationOrigin();
		if (!origin) throw new Error(t("pluginActivation.routePending"));
		const res = await boundRpc.setPluginEnabled(id, enabled);
		if (!res.success) throw new Error(res.error);
		const data = res.data as { activation?: string } | undefined;
		await handlePluginActivation(
			data?.activation,
			{ pluginId: id, expected: enabled ? "enabled" : "disabled" },
			origin,
		);
		if (isPluginActivationOriginActive(origin)) {
			await ctx.hydrateSession();
			toast({
				variant: "success",
				message: t(enabled ? "pluginAction.enabled" : "pluginAction.disabled", { name: id }),
			});
		}
	};

	// ═══════════════════════════════════════════════════════════════════
	// SESSION
	// ═══════════════════════════════════════════════════════════════════
	// /new, /clear and /fresh replace/rotate session state server-side and would
	// silently abort an in-flight run — guard client-side with the busy toast.
	act("new", "session", () => whenIdle(() => ctx.rpc.newSession()), {
		shortcut: "⌘N",
		// Replacing the session mid-run would abort it; idle it's harmless.
		guard: ctx.isStreaming ? "destructive" : undefined,
	});
	act("new-tab", "session", () => useTabsStore.getState().openTab(), { shortcut: kbd("tab.new") });
	act("new-chat-tab", "session", () => useTabsStore.getState().openTab({ kind: "chat" }), {
		shortcut: kbd("tab.newChat"),
	});
	win("new-worktree-tab", "session", () => ui().openWorktreeDialog(), {
		label: t("hotkeys.row.tabNewWorktree"),
		description: null,
		shortcut: kbd("tab.newWorktree"),
	});
	// A live run arms the tab chip's inline confirm instead of closing.
	act("close-tab", "session", () => closeActiveTab(), {
		label: t("hotkeys.row.tabClose"),
		description: null,
		shortcut: kbd("tab.close"),
	});
	act("reopen-tab", "session", () => useTabsStore.getState().reopenClosedTab(), {
		label: t("hotkeys.row.tabReopen"),
		description: null,
		shortcut: kbd("tab.reopen"),
	});
	pick("quick-open", "session", () => ui().openQuickOpen(), {
		label: t("quickOpen.title"),
		description: t("quickOpen.placeholder"),
		shortcut: kbd("quickOpen"),
	});
	act("search-files", "session", () => ui().openFilesSearch(), {
		label: t("filesPanel.contentSearch.toggle"),
		description: t("filesPanel.contentSearch.hint"),
		shortcut: kbd("files.search"),
	});
	act(
		"close-other-tabs",
		"session",
		async () => {
			const keep = useTabsStore.getState().activeTabId;
			if (!keep) return;
			const kept = await closeOtherTabs(keep);
			if (kept > 0) toast({ variant: "info", message: t("tabs.closeOthersKept", { count: kept }) });
		},
		{ label: t("tabs.menu.closeOthers"), description: null },
	);
	act("clear", "session", () => whenIdle(() => clearSessionContext()), { guard: "destructive" });
	pick("resume", "session", ctx.openSessionPicker, { shortcut: kbd("sessions.search") });
	win("import", "session", () => ctx.openImportDialog());
	submenu("session", "session", [
		subWindow("session info", () => ctx.openInsights("stats", "session")),
		// /session delete + /session pin stay forwarded — need dedicated RPC (P1).
		sub("session delete", "/session delete", undefined, "destructive"),
		sub("session pin", "/session pin ", "[account]"),
	]);
	entry(
		"rename",
		"session",
		ctx.fixedTitle
			? { kind: "unavailable", reason: t("bots.chats.fixedTitle") }
			: { kind: "picker", open: ctx.openRenameDialog },
	);
	pick("handoff", "session", ctx.openHandoffDialog);
	act("export", "session", () => exportSessionHtml());
	win("share", "session", () => ui().openShareSession());
	act("dump", "session", () => dumpTranscriptToClipboard());
	pick("branch", "session", ctx.openBranchPicker);
	act("fork", "session", () => ctx.forkSession());
	win("tree", "session", ctx.openSessionTree);
	act("delete", "session", deleteSessionFromGui, {
		aliases: ["drop"],
		description: t("cmd.drop.desc"),
		guard: "destructive",
	});
	act("close", "session", () => window.close(), { guard: "destructive" });
	act("restart", "other", restartSidecarFromGui, { guard: "destructive" });
	// `window.close()` used to hide behind this name, which left every other
	// window (and its running agents) open while reporting the app as quit.
	act("quit", "other", () => window.omp.app.quit(), { aliases: ["exit"], guard: "destructive" });
	act("retry", "session", () => ctx.retryTurn(), { shortcut: kbd("retry"), guard: "turn" });
	act("resend", "session", () => ctx.retryLastTurn(), { guard: "turn" });
	// /queue focuses the composer prefilled with the yield-queue shorthand ("-> ").
	act("queue", "session", () => prefillQueueShorthand());
	act(
		"dequeue",
		"session",
		() => restoreQueuedMessages(() => toast({ variant: "info", message: t("input.dequeueEmpty") })),
		{ label: t("hotkeys.row.dequeue"), description: null, shortcut: kbd("dequeue") },
	);
	// The composer's own actions, which had chords or buttons but no palette row. Stop is the toolbar's Stop (Esc);
	// History, Expand and Attach are answered by the focused composer (`lib/composer-actions.ts`).
	act("stop", "session", () => abortActiveTurn(undefined, undefined, "palette"), { shortcut: "Esc" });
	act("history", "session", () => requestComposerAction("history"), { shortcut: "⌃R" });
	act("expand", "session", () => requestComposerAction("expand"), { shortcut: "⌃G" });
	act("attach", "session", () => requestComposerAction("attach"));

	// ═══════════════════════════════════════════════════════════════════
	// MODEL
	// ═══════════════════════════════════════════════════════════════════
	pick("model", "model", ctx.openModelPicker, { aliases: ["models"], shortcut: kbd("model.select") });
	pick("switch", "model", ctx.openModelPicker);
	act("model cycle", "model", () => ctx.rpc.cycleModel(), { shortcut: kbd("model.cycleForward") });
	act("thinking cycle", "model", () => ctx.rpc.cycleThinkingLevel(), { shortcut: kbd("thinking.cycle") });
	tog(
		"fast",
		"model",
		() => ctx.fastModeEnabled,
		e =>
			runSessionCommand(ctx.rpc.setFastMode(e), "Fast mode", data => {
				const d = data as { enabled?: boolean; active?: boolean } | undefined;
				useModelStore.setState({ fastModeEnabled: d?.enabled ?? e, fastModeActive: d?.active ?? false });
			}),
	);
	tog(
		"slow",
		"model",
		() => useModelStore.getState().slowModeEnabled,
		e =>
			runSessionCommand(boundRpc.setSlowMode(e), t("cmd.slow"), data => {
				const d = data as { enabled?: boolean } | undefined;
				useModelStore.setState({ slowModeEnabled: d?.enabled ?? e });
			}),
	);
	tog(
		"prewalk",
		"model",
		() => ctx.prewalkArmed,
		e =>
			runSessionCommand(ctx.rpc.setPrewalk(e), t("cmd.prewalk"), data => {
				const d = data as { enabled?: boolean } | undefined;
				useSessionStore.setState({ prewalkArmed: d?.enabled ?? e });
			}),
	);
	submenu("advisor", "model", [
		subAction("advisor on", () => setAdvisor(true)),
		subAction("advisor off", () => setAdvisor(false)),
		// Text reports stay forwarded until a structured RPC exists (contract).
		sub("advisor status", "/advisor status"),
		sub("advisor dump", "/advisor dump"),
	]);
	win("model-roles", "model", () => ctx.openSettings("models:roles"));
	win("model-compare", "model", () => ctx.openSettings("orchestration:compare"), { aliases: ["compare"] });
	win("benchmark", "model", ctx.openBenchmark, { aliases: ["bench", "performance"] });

	// ═══════════════════════════════════════════════════════════════════
	// CONTEXT
	// ═══════════════════════════════════════════════════════════════════
	act(
		"compact",
		"context",
		async () => {
			const { response: res, cancelled, skipped } = await runManualMaintenance("compact", () => ctx.rpc.compact());
			if (skipped) return;
			if (cancelled) {
				toast({ variant: "info", message: t("command.compactCancelled") });
				return;
			}
			if (!res.success) throw new Error(res.error);
			await ctx.hydrateSession();
			toast({ variant: "success", message: t("command.compactedTitle") });
		},
		{ guard: "destructive" },
	);
	submenu(
		"shake",
		"context",
		(["elide", "images", "thinking"] as const).map(mode =>
			subAction(`shake ${mode}`, () => shakeContextFromGui(mode), { guard: "destructive" }),
		),
	);
	win("context", "insights", () => ctx.openInsights("stats", "session"));
	tog(
		"auto-compact",
		"context",
		() => ctx.autoCompaction,
		e =>
			runSessionCommand(ctx.rpc.setAutoCompaction(e), "Auto-compaction", data =>
				useSettingsStore
					.getState()
					.update({ autoCompaction: (data as { enabled?: boolean } | undefined)?.enabled ?? e }),
			),
	);
	tog(
		"auto-retry",
		"context",
		() => ctx.autoRetry,
		e =>
			runSessionCommand(ctx.rpc.setAutoRetry(e), "Auto-retry", data =>
				useSettingsStore
					.getState()
					.update({ autoRetry: (data as { enabled?: boolean } | undefined)?.enabled ?? e }),
			),
	);
	act("fresh", "context", () => whenIdle(() => freshProviderStateFromGui()), { guard: "destructive" });

	// ═══════════════════════════════════════════════════════════════════
	// TOOLS
	// ═══════════════════════════════════════════════════════════════════
	win("tools", "tools", () => ui().openActiveTools());
	submenu("computer", "tools", [
		// Same set_setting mutation the SettingsWindow computer.enabled toggle uses.
		subAction("computer on", () => writeSetting("computer.enabled", true, t("computer.on"))),
		subAction("computer off", () => writeSetting("computer.enabled", false, t("computer.off"))),
		subAction("computer status", async () => {
			const value = await readSetting("computer.enabled");
			toast({
				variant: "info",
				title: t("cmd.computer"),
				message: t(value === true ? "computer.on" : "computer.off"),
			});
		}),
	]);
	// Same set_setting mutation the SettingsWindow browser.headless toggle uses.
	submenu("browser", "tools", [
		subAction("browser headless", () => writeSetting("browser.headless", true, t("browser.headlessOn"))),
		subAction("browser visible", () => writeSetting("browser.headless", false, t("browser.visibleOn"))),
	]);
	pick("force", "tools", () => ui().openForceTool());
	submenu("todo", "tools", [
		subAction("todo edit", () => {
			// The dock card self-hides with no todos — say so instead of no-oping.
			const hasTodos = useTodoStore.getState().phases.some(phase => phase.tasks.length > 0);
			if (!hasTodos) {
				toast({ variant: "info", message: translate("todoPanel.empty") });
				return;
			}
			// A finished list has left the dock; editing it is an explicit ask to bring it back.
			useTodoStore.getState().revealClosed();
			ctx.focusDockCard("todo");
		}),
		subAction("todo copy", () => copyTodosToClipboard()),
		subAction("todo export", () => exportTodos()),
		subAction("todo import", () => importTodosFromFile()),
	]);

	// ═══════════════════════════════════════════════════════════════════
	// PROVIDERS
	// ═══════════════════════════════════════════════════════════════════
	win("providers", "providers", ctx.openProviders, { aliases: ["setup"] });
	win("add-provider", "providers", ctx.openProviderConfig, { aliases: ["provider-config", "custom-provider"] });
	win("usage", "insights", () => ctx.openInsights("usage"));
	win("login", "providers", ctx.openProviders, { label: t("cmd.openLogin"), description: t("cmd.openLogin.desc") });
	win("logout", "providers", ctx.openProviders, { label: t("cmd.openLogout"), description: t("cmd.openLogout.desc") });

	// ═══════════════════════════════════════════════════════════════════
	// EXTENSIONS
	// ═══════════════════════════════════════════════════════════════════
	win("skills", "extensions", () => ctx.openSettings("tools:skills"));
	win("hooks", "extensions", () => ctx.openSettings("tools:hooks"));
	win("commands", "extensions", () => ctx.openSettings("tools:commands"));
	submenu("mcp", "extensions", [
		subWindow("mcp panel", () => ctx.openSettings("tools:mcp"), { desc: true }),
		subWindow("mcp list", () => ctx.openSettings("tools:mcp"), { desc: true, typedAsPrompt: true }),
		// add/test are covered natively by the MCP tab (wizard + cards); reauth with a name signs in from here.
		subWindow("mcp add", () => ctx.openSettings("tools:mcp")),
		subAction("mcp remove", args => runMcpAction("remove", args)),
		subWindow("mcp test", () => ctx.openSettings("tools:mcp")),
		subAction("mcp enable", args => runMcpAction("enable", args)),
		subAction("mcp disable", args => runMcpAction("disable", args)),
		subAction("mcp reauth", args => runMcpReauth(args)),
		sub("mcp unauth", "/mcp unauth ", "<name>"),
		subAction("mcp reconnect", args => runMcpAction("reconnect", args)),
		subAction("mcp reload", () => runMcpReload()),
		sub("mcp resources", "/mcp resources"),
		sub("mcp prompts", "/mcp prompts"),
		sub("mcp notifications", "/mcp notifications"),
		sub("mcp help", "/mcp help"),
	]);
	submenu("marketplace", "extensions", [
		subWindow("marketplace panel", () => ctx.openSettings("tools:marketplaces"), { desc: true }),
		subWindow("marketplace list", () => ctx.openSettings("tools:marketplaces"), { desc: true }),
		subAction("marketplace add", args => runMarketplaceAction("add", args)),
		subAction("marketplace remove", args => runMarketplaceAction("remove", args)),
		subAction("marketplace update", args => runMarketplaceAction("update", args)),
		subWindow("marketplace discover", () => ctx.openSettings("tools:marketplaces")),
		subWindow("marketplace install", () => ctx.openSettings("tools:marketplaces")),
		subAction("marketplace uninstall", args => runMarketplaceAction("uninstall", args)),
		subWindow("marketplace installed", () => ctx.openSettings("tools:plugins"), { desc: true }),
		subAction("marketplace upgrade", args => runMarketplaceAction("upgrade", args)),
		sub("marketplace help", "/marketplace help"),
	]);
	submenu("plugins", "extensions", [
		subWindow("plugins panel", () => ctx.openSettings("tools:plugins"), { desc: true }),
		sub("plugins list", "/plugins list"),
		subAction("plugins enable", args => runPluginEnabled(true, args)),
		subAction("plugins disable", args => runPluginEnabled(false, args)),
	]);
	act("reload-plugins", "extensions", () => reloadPluginsFromGui(ctx.hydrateSession));
	// The Memory page (Settings › Memory); stock's `/memory` subcommands (they mutate stock's own backends) are not offered.
	win("memory", "extensions", () => ctx.openSettings("memory"));
	submenu(
		"security",
		"extensions",
		(
			[
				["plan"],
				["scan"],
				["status"],
				["cancel"],
				["scans"],
				["show", "<id>"],
				["import", "<path>"],
				["export"],
				["validate", "<id>"],
				["compare"],
				["disposition"],
			] as const
		).map(([verb, argUsage]) => sub(`security ${verb}`, `/security ${verb}${argUsage ? " " : ""}`, argUsage)),
	);
	win("templates", "extensions", () => ctx.openSettings("tools:templates"), { aliases: ["prompt-templates"] });
	submenu("ssh", "extensions", [
		// The native page owns host selection, validation, and confirmation.
		subWindow("ssh list", () => ctx.openSettings("connections:ssh")),
		subWindow("ssh add", () => ctx.openSettings("connections:ssh")),
		subWindow("ssh remove", () => ctx.openSettings("connections:ssh")),
		sub("ssh help", "/ssh help"),
	]);

	// ═══════════════════════════════════════════════════════════════════
	// MODES
	// ═══════════════════════════════════════════════════════════════════
	win("goal", "modes", () => ctx.openModes("goal"));
	win("autopilot", "modes", () => ctx.openModes("autopilot"));
	// The Modes window is the native form of TUI /modes; without this row the
	// sidecar-advertised command merges in as a dead "TUI-only" entry.
	win("modes", "modes", () => ctx.openModes());
	// Run settings is the Run chip's popover: Mode, Thinking, Tool approval, Delegation, Fast mode, Advanced.
	win("run", "modes", () => ctx.openModes(), { aliases: ["run-settings", "approval", "delegation"] });

	// ═══════════════════════════════════════════════════════════════════
	// WORKSPACE
	// ═══════════════════════════════════════════════════════════════════
	// /dirs and /remove-dir open the workspace-directories dialog (it lists the
	// roots and confirms removals inline); /add-dir and /move go straight to
	// the native directory picker + RPC, with the same client-side busy guard
	// as /new and /clear (the server also refuses with the "busy" code).
	const pickDirAnd = async (apply: (path: string) => Promise<unknown>): Promise<void> => {
		if (isBusy()) return;
		const path = await pickFocusedTabDirectory();
		if (path) await apply(path);
	};
	pick("move", "workspace", () => void pickDirAnd(moveSessionTo));
	pick("add-dir", "workspace", () => void pickDirAnd(addWorkspaceDirectory));
	win("remove-dir", "workspace", () => ctx.openSettings("workspace"));
	pick("switch-project", "workspace", () => ui().openProjectPicker(), { label: t("titlebar.switchProject") });
	pick(
		"open-project",
		"workspace",
		() => {
			if (useSessionStore.getState().isStreaming) {
				toast({ variant: "warning", message: t("sessionSwitch.busyBlocked") });
				return;
			}
			void selectFocusedTabProject().catch(error => toastError({ title: t("titlebar.openProjectFailed"), error }));
		},
		{ label: t("sidebar.project.open"), description: null },
	);
	win("dirs", "workspace", () => ctx.openSettings("workspace"));
	win("git", "panel", () => ui().setPanelTab("diff"), { shortcut: kbd("panel.diff") });
	for (const view of ["terminal", "preview", "files"] as const) {
		win(view, "panel", () => ui().setPanelTab(view), {
			label: t(`panel.tabs.${view}`),
			description: t("panel.title"),
			shortcut: kbd(`panel.${view}`),
		});
	}
	act("new-terminal", "panel", () => ui().newTerminal(), {
		label: t("hotkeys.row.terminalNew"),
		description: t("panel.title"),
		shortcut: kbd("terminal.new"),
	});
	act("quick-terminal", "panel", () => ui().setQuickTerminalOpen(true), {
		label: t("hotkeys.row.terminalQuick"),
		description: t("quickTerminal.desc"),
		shortcut: kbd("terminal.quick"),
	});
	// Saved terminal commands (Orca's quick commands, FT37) the palette passes: its tab's folder's and every project's,
	// each run in that tab's terminal as `runInTerminal` does.
	const saved = ctx.terminalCommands;
	if (saved)
		for (const command of saved.commands)
			act(
				`terminal-command-${command.id}`,
				"panel",
				() =>
					void runInTerminal(saved.tabId, command.command).catch(error =>
						toastError({ title: t("panel.terminal.failed"), error }),
					),
				{ label: t("panel.terminal.commands.run", { name: command.label }), description: command.command },
			);
	// The session views that open as sheets (`jobs` and `tree` are their own commands above and below).
	for (const [name, view] of [
		["logs", "logs"],
		["work-tree", "work"],
	] as const) {
		win(name, "panel", () => ui().openViewSheet(view), {
			label: t(`viewSheet.${view}`),
			description: t(`viewSheet.${view}.desc`),
		});
	}
	act("toggle-panel", "panel", () => ui().togglePanel(), {
		label: t("hotkeys.row.panel"),
		description: null,
		shortcut: kbd("panel.toggle"),
	});

	// ═══════════════════════════════════════════════════════════════════
	// VIEW
	// ═══════════════════════════════════════════════════════════════════
	pick("theme", "settings", ctx.openThemePicker);
	act("toggle-sidebar", "settings", () => ui().toggleSidebar(), {
		label: t("hotkeys.row.sidebar"),
		description: null,
		shortcut: kbd("sidebar.toggle"),
	});
	act("reveal-current", "settings", () => askSidebar("reveal-current"), {
		label: t("sidebar.revealCurrent"),
		description: null,
	});
	act("fold-projects", "settings", () => askSidebar("fold-projects"), {
		label: t("sidebar.foldAll.collapse"),
		description: null,
	});
	act("unfold-projects", "settings", () => askSidebar("unfold-projects"), {
		label: t("sidebar.foldAll.expand"),
		description: null,
	});
	act("clone-repository", "workspace", () => askSidebar("clone"), {
		label: t("sidebar.project.clone"),
		description: null,
	});
	act(
		"toggle-thinking-blocks",
		"settings",
		() => setDisplayPreference("hideThinkingBlock", !readDisplayPreference("hideThinkingBlock")),
		{ label: t("hotkeys.row.thinkingToggle"), description: null, shortcut: kbd("thinking.toggle") },
	);
	act("focus-work-board", "settings", () => void focusWorkBoard(), {
		label: t("hotkeys.row.workBoard"),
		description: null,
		shortcut: kbd("board.focus"),
	});
	act("expand-tools", "settings", () => ui().toggleToolsExpandAll(), {
		label: t("hotkeys.row.expandTools"),
		description: null,
		shortcut: kbd("tools.expand"),
	});
	win("settings", "settings", () => ctx.openSettings(), { shortcut: kbd("settings") });
	submenu(
		"output-style",
		"settings",
		OUTPUT_STYLE_IDS.map(style =>
			subAction(`output-style ${style}`, () => useOutputStyleStore.getState().setStyle(style), {
				category: "settings",
			}),
		),
		{ aliases: ["style"] },
	);
	submenu("autoclear", "settings", [
		subAction("autoclear on", args => setIdleCompaction(true, args), { category: "settings" }),
		subAction("autoclear off", () => setIdleCompaction(false), { category: "settings" }),
		subWindow("autoclear settings", () => ctx.openSettings("agent:setting-compaction.idleEnabled"), {
			category: "settings",
		}),
	]);
	win("websearch", "settings", () => ctx.openSettings("models:setting-providers.webSearch"));
	win("connect", "settings", () => ctx.openSettings("connections:remote"));
	win("doctor", "settings", () => ctx.openSettings("updates:setting-machine-setup"));
	win("stats", "insights", () => ctx.openInsights("stats", "all"));
	win("feedback", "help", ctx.openFeedback);
	win("jobs", "panel", () => ui().openJobs());
	win("changelog", "help", () => ui().openChangelog());
	act("check-updates", "help", () => checkForUpdatesInPlace());
	act("copy", "session", args => copyFromChat(args));
	win("hotkeys", "help", () => ctx.openSettings("keyboard"), { shortcut: kbd("hotkeys") });
	win("extensions", "settings", () => ctx.openSettings("tools:skills"), { aliases: ["status"] });
	win("agents", "agents", () => ctx.openAgents("definitions"));
	win("hub", "agents", () => ctx.openAgents("live"), { shortcut: kbd("agents.hub") });
	win("prs", "agents", () => ctx.openAgents("prs"), {
		label: t("cmd.prCenter"),
		description: t("cmd.prCenter.desc"),
		shortcut: kbd("pr.center"),
	});
	win("github", "agents", () => ctx.openAgents("github"));

	// ═══════════════════════════════════════════════════════════════════
	// NATIVE INTERACTIVE SURFACES
	// ═══════════════════════════════════════════════════════════════════
	act(
		"btw",
		"session",
		question => {
			const trimmed = question?.trim();
			if (!trimmed) {
				toast({ variant: "info", message: translate("btw.usage") });
				return;
			}
			ui().openBtw(trimmed);
		},
		{ argUsage: "<question>" },
	);
	act("tan", "agents", work => dispatchTan(work), { argUsage: "<work>" });
	act("omfg", "other", complaint => forgeTtsrRule(complaint), { argUsage: "<complaint>" });
	win("debug", "other", () => ui().openDebug());
	win("live", "other", () => ui().openLive());
	// Stock `/open [link]` (builtin-collaboration.ts) opens the newest
	// http(s) link of an assistant message; stock's extractor runs in the bridge.
	act("open", "session", async args => {
		const arg = args?.trim().toLowerCase() ?? "";
		if (arg && arg !== "link" && arg !== "url") {
			toast({ variant: "info", message: translate("cmd.open.usage") });
			return;
		}
		const response = await boundRpc.getLastLink();
		if (!response.success) throw new Error(response.error);
		const href = (response.data as { href?: string | null } | undefined)?.href;
		if (!href) {
			toast({ variant: "info", message: translate("cmd.open.none") });
			return;
		}
		await window.omp.system.openExternal(href);
		toast({ variant: "info", message: translate("cmd.open.opening", { href }) });
	});
	// Stock serves these only in its terminal UI (a `handleTui` without `handle`),
	// so RPC would hand the text to the model. Say where they run instead.
	for (const [name, reason] of [
		["collab", "unavailable.collab"],
		["join", "unavailable.collab"],
		["leave", "unavailable.collab"],
		["record", "unavailable.record"],
	] as const) {
		entry(name, "other", { kind: "unavailable", reason: t(reason) }, { label: `/${name}` });
	}
	// Stock's `/cleanse` board needs its TUI; `omp cleanse [request] [flags]` runs the same pipeline
	// (stock `commands/cleanse.ts`) in the tab's own terminal, in the tab's folder (C164).
	act(
		"cleanse",
		"other",
		async args => {
			const tabs = useTabsStore.getState();
			const tabId = focusedSessionRuntime()?.tabId ?? tabs.activeTabId;
			const tab = tabs.tabs.find(entry => entry.id === tabId);
			if (!tab) return;
			const request = args?.trim();
			await runInTerminal(tab.id, request ? `omp cleanse ${request}` : "omp cleanse");
		},
		{ label: "/cleanse" },
	);
	tog(
		"pause",
		"agents",
		() => useSessionStore.getState().agentsPaused,
		async enabled => {
			await runSessionCommand(boundRpc.setAgentsPaused(enabled), t("cmd.pause"), data => {
				const state = data as { paused: boolean; pausedAt?: number };
				useSessionStore.setState({ agentsPaused: state.paused, agentsPausedAt: state.pausedAt ?? null });
			});
		},
	);
	act(
		"guided-goal",
		"modes",
		async initial => {
			const response = await boundRpc.guidedGoal(initial);
			if (!response.success) throw new Error(response.error);
		},
		{ guard: "turn" },
	);

	// Merge sidecar-advertised commands not already covered. A name claimed by
	// a native item — as its name OR one of its aliases — is dropped: `/models`
	// and `/modes` must not appear as dead rows next to the working picker.
	for (const cmd of ctx.availableCommands) {
		if (claimed.has(cmd.name)) continue;
		// Keep terminal-only commands visible as disabled rows. The palette is
		// the GUI's command index; hiding a command makes its client limitation opaque.
		add({
			name: cmd.name,
			label: `/${cmd.name}`,
			description: cmd.description,
			category: "other",
			affordance:
				cmd.textModeExecutable === false
					? { kind: "unavailable", reason: t("palette.tuiOnly") }
					: p(`/${cmd.name}${cmd.input?.hint ? " " : ""}`, cmd.input?.hint),
		});
	}

	return items;
}

/** Hand text to the composer and focus it (the omp:fill-composer channel also
 *  serves starter cards, dequeue restore, and session-tree restore). */
export function prefillComposer(text: string): void {
	window.dispatchEvent(new CustomEvent("omp:fill-composer", { detail: { text } }));
}

/** /queue prefill: focus the composer with the yield-queue shorthand ("-> "). */
function prefillQueueShorthand(): void {
	prefillComposer("-> ");
}

/**
 * The composer text a palette row needs from the user, or null when the row can
 * run as-is. The palette has no argument entry, so a parameterized command
 * returns its own slash form for the composer instead of being dispatched
 * without its argument (which only ever produced a `Usage:` reply).
 */
export function commandArgPrefill(item: CommandMenuItem): string | null {
	const affordance = item.affordance;
	if (affordance.kind === "prompt") return affordance.argUsage === undefined ? null : affordance.text;
	if (affordance.kind === "action") return affordance.argUsage === undefined ? null : `/${item.name} `;
	return null;
}

/** /shake elide|images|thinking: confirm, then drop context via shake_context RPC;
 *  the toast carries the agent's removed summary. */
async function shakeContextFromGui(mode: "elide" | "images" | "thinking"): Promise<void> {
	const confirmKey =
		mode === "images" ? "shake.confirmImages" : mode === "thinking" ? "shake.confirmThinking" : "shake.confirmElide";
	if (!window.confirm(translate(confirmKey))) return;
	const response = await focusedRpc().shakeContext(mode);
	if (!response.success) {
		toastError({ title: translate("cmd.shake"), error: response });
		return;
	}
	const removed = (response.data as { removed?: string } | undefined)?.removed;
	toast({ variant: "success", title: translate("cmd.shake"), message: removed ?? translate("shake.success") });
}

/** /fresh: rotate provider stream state via the fresh RPC; the server's busy
 *  refusal (mid-stream) rides a warning toast instead of failing hard. */
async function freshProviderStateFromGui(): Promise<void> {
	const response = await focusedRpc().fresh();
	if (!response.success) {
		toastError({ title: translate("cmd.fresh"), error: response, variant: "warning" });
		return;
	}
	toast({ variant: "success", message: translate("fresh.success") });
}

/** /reload-plugins: reload plugin state via the reload_plugins RPC, toast the
 *  post-reload counts, and rehydrate so the extensions inventory refreshes. */
async function reloadPluginsFromGui(hydrate: () => Promise<void>): Promise<void> {
	const response = await focusedRpc().reloadPlugins();
	if (!response.success) {
		toastError({ title: translate("cmd.reloadPlugins"), error: response });
		return;
	}
	// A plugin changed on disk may bring, grow or drop panels and editors: every window reader reads its listing again.
	refreshPluginUi();
	const counts = (response.data as { plugins?: number; skills?: number; commands?: number } | undefined) ?? {};
	toast({
		variant: "success",
		title: translate("cmd.reloadPlugins"),
		message: translate("reloadPlugins.success", {
			plugins: counts.plugins ?? 0,
			skills: counts.skills ?? 0,
			commands: counts.commands ?? 0,
		}),
	});
	await hydrate();
}

async function copyFromChat(args?: string): Promise<void> {
	const kind = args?.trim().toLowerCase();
	if (!kind) {
		useUiStore.getState().openCopySelector();
		return;
	}
	if (kind !== "code" && kind !== "cmd" && kind !== "command") {
		toast({ variant: "info", message: translate("copySelector.usage") });
		return;
	}
	const response = await focusedRpc().getCopyTargets();
	if (!response.success) throw new Error(response.error);
	const targets = (response.data as { targets?: CopyTarget[] } | undefined)?.targets ?? [];
	let target: CopyTarget | undefined;
	if (kind === "code") {
		for (const root of targets) {
			const blocks = root.children?.filter(child => child.id.includes(":code:"));
			if (blocks?.length) {
				target = blocks[blocks.length - 1];
				break;
			}
		}
	} else {
		target = targets.find(candidate => candidate.id.startsWith("cmd:"));
	}
	if (target?.content === undefined) {
		toast({
			variant: "info",
			message: translate(kind === "code" ? "copySelector.noCode" : "copySelector.noCommand"),
		});
		return;
	}
	if (!(await copyText(target.content))) throw new Error(translate("copySelector.failed"));
	toast({ variant: "success", message: target.copyMessage ?? translate("copySelector.copied") });
}

async function dispatchTan(work?: string): Promise<void> {
	const runtime = focusedSessionRuntime();
	const trimmed = work?.trim();
	if (!trimmed) {
		toast({ variant: "info", message: translate("tan.usage") });
		return;
	}
	const response = await focusedRpc().tan(trimmed);
	if (!response.success) throw new Error(response.error);
	const data = response.data as { jobId?: string } | undefined;
	toast({ variant: "success", message: translate("tan.dispatched", { id: data?.jobId ?? "" }) });
	if (runtime) await hydrateTabSession(runtime.tabId);
	else await hydrateSession();
}

async function forgeTtsrRule(complaint?: string): Promise<void> {
	const trimmed = complaint?.trim();
	if (!trimmed) {
		toast({ variant: "info", message: translate("omfg.usage") });
		return;
	}
	const response = await focusedRpc().omfg(trimmed);
	if (!response.success) throw new Error(response.error);
	const data = response.data as { state?: "saved" | "rejected" | "aborted"; savedPath?: string } | undefined;
	if (data?.state === "saved") {
		toast({ variant: "success", message: translate("omfg.saved", { path: data.savedPath ?? "" }) });
	} else {
		toast({ variant: "info", message: translate(data?.state === "rejected" ? "omfg.rejected" : "omfg.aborted") });
	}
}

export async function retryFailedTurn(rpc: TabRpc): Promise<void> {
	const response = await rpc.retry();
	if (!response.success) throw new Error(response.error);
	const data = response.data as { retried?: boolean } | undefined;
	if (!data?.retried) {
		toast({
			variant: "warning",
			title: translate("palette.retryNothing"),
			message: translate("palette.retryNothingDesc"),
		});
	}
}

/**
 * `/delete` and the palette's Delete session: the focused tab's session goes as the sidebar's delete
 * takes it — the tab closes (the window's last tab gives way to the empty start tab), then main deletes
 * the stored file once the tab's omp has exited. No session replaces it.
 */
export async function deleteSessionFromGui(): Promise<void> {
	const { tabs, activeTabId } = useTabsStore.getState();
	const tab = tabs.find(entry => entry.id === activeTabId);
	if (!tab) return;
	const session = sessionRuntimeStore<SessionStore>(tab.id, "session")?.getState() ?? useSessionStore.getState();
	// Closing a running tab would kill its turn; the sidebar refuses the same way.
	if (session.isStreaming || session.isCompacting || tab.status === "running" || tab.compacting) {
		toast({ variant: "warning", message: translate("sidebar.menu.taskRunning") });
		return;
	}
	if (!window.confirm(translate("drop.confirm"))) return;
	const sessionPath = tab.sessionPath ?? session.sessionFile ?? undefined;
	const nativeOwner = nativeDeleteTargetOf(sessionPath, tab);
	if (!(await useTabsStore.getState().closeDeletedSession(sessionPath ?? "", tab.id))) return;
	if (sessionPath)
		await (nativeOwner
			? window.omp.sessions.delete(sessionPath, tab.device, nativeOwner)
			: tab.device === undefined
				? window.omp.sessions.delete(sessionPath)
				: window.omp.sessions.delete(sessionPath, tab.device));
	toast({ variant: "success", message: translate("drop.success") });
}

export async function forkSessionFromGui(): Promise<void> {
	const runtime = focusedSessionRuntime();
	const response = await focusedRpc().fork();
	if (!response.success) throw new Error(response.error);
	const data = response.data as { cancelled?: boolean } | undefined;
	if (data?.cancelled) {
		toast({ variant: "info", message: translate("fork.cancelled") });
		return;
	}
	if (runtime) await hydrateTabSession(runtime.tabId);
	else await hydrateSession();
	toast({ variant: "success", message: translate("fork.success") });
}

/** Live session state a command menu reflects: the palette subscribes to it, other callers read it once. */
type CommandContextSnapshot = Pick<
	CommandRegistryContext,
	| "isStreaming"
	| "fixedTitle"
	| "fastModeEnabled"
	| "autoCompaction"
	| "autoRetry"
	| "prewalkArmed"
	| "availableCommands"
	| "keymapOverrides"
	| "terminalCommands"
>;

/** The one assembly of a command context: UI openers, shared session actions, and RPCs bound to `rpc`. */
export function createCommandContext(
	snapshot: CommandContextSnapshot,
	{ t, rpc, hydrateSession }: Pick<CommandRegistryContext, "t" | "hydrateSession"> & { rpc: TabRpc },
): CommandRegistryContext {
	const ui = useUiStore.getState();
	return {
		...snapshot,
		t,
		openModelPicker: ui.openModelPicker,
		openSettings: ui.openSettings,
		openProviders: ui.openProviders,
		openFeedback: ui.openFeedback,
		openRenameDialog: ui.openRenameDialog,
		openSessionPicker: ui.openSessionPicker,
		openBranchPicker: ui.openBranchPicker,
		openSessionTree: ui.openSessionTree,
		openBenchmark: ui.openBenchmark,
		openHandoffDialog,
		openThemePicker: ui.openThemePicker,
		openModes: ui.openModes,
		openAgents: ui.openAgents,
		openInsights: ui.openInsights,
		openImportDialog: ui.openImportDialog,
		openProviderConfig: ui.openProviderConfig,
		focusDockCard: ui.focusDockCard,
		retryTurn: () => retryFailedTurn(rpc),
		retryLastTurn: () =>
			retryLastTurnShared(() =>
				toast({ variant: "warning", title: t("palette.retryNothing"), message: t("palette.retryNothingDesc") }),
			),
		forkSession: forkSessionFromGui,
		hydrateSession,
		rpc: {
			setFastMode: enabled => rpc.setFastMode(enabled),
			setAutoCompaction: enabled => rpc.setAutoCompaction(enabled),
			setAutoRetry: enabled => rpc.setAutoRetry(enabled),
			compact: instructions => rpc.compact(instructions),
			newSession: newSessionNow,
			setPrewalk: enabled => rpc.setPrewalk(enabled),
			cycleModel: () => rpc.cycleModel(),
			cycleThinkingLevel: () => rpc.cycleThinkingLevel(),
		},
	};
}

/**
 * Build the same canonical affordance list used by CommandPalette from the
 * live stores. Non-component submit paths use this to execute GUI-native
 * builtins instead of forwarding TUI-only command text to the model.
 */
export function buildCurrentCommandMenu(availableCommands: AvailableCommand[]): CommandMenuItem[] {
	const runtime = focusedSessionRuntime();
	const session = useSessionStore.getState();
	const model = useModelStore.getState();
	const settings = useSettingsStore.getState();
	const { tabs, activeTabId } = useTabsStore.getState();
	const tab = tabs.find(entry => entry.id === (runtime?.tabId ?? activeTabId));
	return buildCommandMenu(
		createCommandContext(
			{
				isStreaming: session.isStreaming,
				fixedTitle: Boolean(botHomeName(tab, useBotsStore.getState().state.bots)),
				fastModeEnabled: model.fastModeEnabled,
				autoCompaction: settings.autoCompaction,
				autoRetry: settings.autoRetry,
				prewalkArmed: session.prewalkArmed,
				availableCommands,
			},
			{
				t: translate,
				rpc: focusedRpc(),
				hydrateSession: () => (runtime ? hydrateTabSession(runtime.tabId) : hydrateSession()),
			},
		),
	);
}

/**
 * Stock omp's `get_available_commands` lists only its own builtins, not the
 * modes and windows the GUI serves itself (/goal, /btw, /tan,
 * /settings, …) nor its terminal-only commands (/collab, /record, …). Append
 * those as GUI-only builtins so slash completion offers them and composer
 * submit runs their affordance (or says where they run) instead of sending
 * the text to the model.
 */
export function withGuiCommands(stock: AvailableCommand[]): AvailableCommand[] {
	const advertised = new Set(stock.flatMap(command => [command.name, ...(command.aliases ?? [])]));
	const gui: AvailableCommand[] = [];
	const menu = buildCurrentCommandMenu(stock);
	// A native item describes the names it answers to as well: omp's `/models` is the picker's alias.
	const described = new Map(
		menu.flatMap(item =>
			item.description
				? [item.name, ...(item.aliases ?? [])].map(name => [name, item.description as string] as const)
				: [],
		),
	);
	// omp advertises some commands with their own name as the description ("/jobs jobs"); ours says what they do.
	const named = stock.map(command =>
		command.description === command.name
			? { ...command, description: described.get(command.name) ?? command.description }
			: command,
	);
	for (const item of menu) {
		const kind = item.affordance.kind;
		if (kind !== "action" && kind !== "toggle" && kind !== "picker" && kind !== "window" && kind !== "unavailable")
			continue;
		if (advertised.has(item.name) || item.aliases?.some(alias => advertised.has(alias))) continue;
		gui.push({
			name: item.name,
			aliases: item.aliases,
			description: item.description ?? item.label,
			source: "builtin",
			textModeExecutable: false,
		});
	}
	// Whatever still restates its own name says nothing: the row shows the name alone, never "/models models".
	return [...named, ...gui].map(command => (restatesName(command) ? { ...command, description: "" } : command));
}

// Stock's wire data may omit the description although the type says it is there.
function restatesName(command: Pick<AvailableCommand, "name"> & { description?: string }): boolean {
	const words = (command.description ?? "").trim().replace(/^\//, "").toLowerCase();
	return words === command.name.toLowerCase();
}

/** Group items into palette sections, in `COMMAND_CATEGORIES` order (empty sections omitted). */
export function groupByCategory(items: CommandMenuItem[]): Map<CommandCategory, CommandMenuItem[]> {
	const groups = new Map<CommandCategory, CommandMenuItem[]>(COMMAND_CATEGORIES.map(category => [category, []]));
	for (const item of items) groups.get(item.category)?.push(item);
	for (const [category, list] of groups) if (list.length === 0) groups.delete(category);
	return groups;
}
