/**
 * Making a bot and starting it (Orca's `NewBotDialog.tsx:182-217` create and `BotFirstScreen.tsx:100-214` steps): the
 * core seeds the bot's folder and delivers the first message to its home chat (`bot_first_run.rs`).
 *
 * Opening the home chat is kept per bot (`useBotLaunch`) for the bot page's first screen until its first chat answers.
 * Also the dialogs' store: which bot dialog is open (New bot, Templates, Import, Hand to a bot).
 */
import { create } from "zustand";
import type { BotAppearance } from "../../../shared/bot-avatar";
import type { Bot, BotImportSource } from "../../../shared/bots";
import { isNativeSessionId } from "../../../shared/native-session";
import type { ScheduleDraft } from "../../../shared/schedules";
import { findSessionTab, sameSessionPath } from "../../../shared/session-path-match";
import { drawerModeNow } from "../../hooks/use-shell-mode";
import { loadChunk } from "../../lib/chunk-load";
import { handToTab } from "../../lib/composer-handoff";
import { translate } from "../../lib/i18n";
import { syncBotFeed, useBotsStore } from "../../stores/bots";
import { sessionPathOptionsForDevice, useRemoteStore } from "../../stores/remote";
import { focusSessionTab, type SessionTab, useTabsStore } from "../../stores/tabs";
import { toast, toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { webRuntime } from "../../web/runtime";
import type { BotTemplate } from "./bot-templates";

/** Where a new bot comes from besides a blank start. */
export type BotImportPick = BotImportSource | { app: "other"; folder: string; name: string };

/** A session handed to the bot it is being made for (Hand to a bot › New bot…). */
export interface BotHandOver {
	/** The tab that holds it. */
	tabId: string;
	device?: string;
	title: string;
	text: string;
}

export interface NewBotDraft {
	avatar?: BotAppearance & { avatarAuto?: true };
	name: string;
	device?: string;
	purpose?: string;
	template?: { template: BotTemplate; line: string };
	importFrom?: BotImportPick;
	handOver?: BotHandOver;
}

export type BotDialog =
	| { kind: "new"; draft?: Partial<NewBotDraft> }
	| { kind: "templates"; query?: string; selected?: string; draft?: Partial<NewBotDraft> }
	| { kind: "import" }
	| { kind: "delete"; bot: Bot; onDeleted?: () => void }
	| { kind: "hand"; tabId: string; title: string }
	/** New group, or a group's members (`room`: its id). */
	| { kind: "group"; room?: string };

interface BotDialogsStore {
	dialog: BotDialog | null;
	open: (dialog: BotDialog) => void;
	close: () => void;
}

export const useBotDialogs = create<BotDialogsStore>()(set => ({
	dialog: null,
	open: dialog => set({ dialog }),
	close: () => set({ dialog: null }),
}));

export const openBotDialog = (dialog: BotDialog): void => useBotDialogs.getState().open(dialog);

/**
 * A `.catch` that toasts the failure under `title`. Here, beside the sidebar's bot actions on the first screen, so the
 * bot surfaces' kit (`bot-kit.tsx`, which re-exports it) adds nothing there.
 */
export const toastFailure =
	(title: string) =>
	(error: unknown): void => {
		toastError({ title, error });
	};

export type LaunchStep = "pending" | "running" | "done" | "failed" | "skipped";

/** The new bot's first screen: its home chat's tab opening (its first message is the core's, read from the bot). */
export interface BotLaunch {
	tabId: string | null;
	start: LaunchStep;
	error?: string;
}

export const useBotLaunch = create<{ launches: Record<string, BotLaunch> }>()(() => ({ launches: {} }));

function noteLaunch(id: string, launch: BotLaunch): void {
	useBotLaunch.setState(state => ({ launches: { ...state.launches, [id]: launch } }));
}

/** The first turn of a bot brought over from another app (Orca's `bot-import.ts:62-77`: a prompt, no parser). */
export function importKickoff(source: BotImportPick): string {
	const app = { openclaw: "OpenClaw", hermes: "Hermes", openbot: "OpenBot", other: "another app" }[source.app];
	return [
		`Bring over the bot "${source.name}" from ${app} instead of the usual first-run setup. Its files are in ${source.folder}; read them there, read-only (SOUL.md, IDENTITY.md, AGENTS.md, USER.md, MEMORY.md, memory/, skills/, config files).`,
		"1. Write your own SOUL.md from who it was and how it worked.",
		"2. Write MEMORY.md from what it remembered, one fact per line.",
		"3. Copy the skills you can use into skills/<name>/SKILL.md in your folder.",
		"4. Keys, tokens and logins stay behind: never copy a secret.",
		"Then say in a few lines what you brought over, what you left and what the owner should set up again.",
	].join("\n");
}

/** Resolves with the bot once `ready` says so of the state (60 s at most), else null. */
function whenBot(target: Bot, ready: (bot: Bot) => boolean): Promise<Bot | null> {
	const { promise, resolve } = Promise.withResolvers<Bot | null>();
	const check = () =>
		useBotsStore.getState().state.bots.find(bot => bot.id === target.id && bot.device === target.device);
	const now = check();
	if (!now) return Promise.resolve(null);
	if (ready(now)) return Promise.resolve(now);
	const timer = setTimeout(() => {
		stop();
		resolve(null);
	}, 60_000);
	const stop = useBotsStore.subscribe(() => {
		const bot = check();
		if (bot && !ready(bot)) return;
		clearTimeout(timer);
		stop();
		resolve(bot ?? null);
	});
	return promise;
}

/** The owner's Try again on a first message that got no word: the core sends it again when that still holds. */
export function retryKickoff(botId: string): Promise<void> {
	return useBotsStore
		.getState()
		.command({ action: "kickoff", id: botId, asked: true })
		.then(() => undefined, toastFailure(translate("bots.first.retryFailed")));
}

/** Saves a template's routines, off, waking the bot's home chat (so they run as the bot, in its chat). */
async function saveRoutines(bot: Bot, template: BotTemplate): Promise<void> {
	if (template.routines.length === 0) return;
	const homed = await whenBot(bot, known => known.home !== null);
	if (!homed?.home) return;
	for (const routine of template.routines) {
		const draft: ScheduleDraft = {
			name: `${homed.name}: ${routine.label}`,
			prompt: `Do your scheduled "${routine.label}" now, as SOUL.md and your skills say. End with NO_REPLY when nothing is worth saying.`,
			cwd: homed.folder,
			frequency: routine.frequency,
			model: homed.model,
			autoApprove: homed.autoApprove,
			enabled: false,
			wakeSession: homed.home,
		};
		await window.omp.schedules.command({ action: "save", draft }, bot.device);
	}
}

/**
 * Makes the bot with its optional first message and opens its home chat;
 * saves a template's routines (off) once the home chat exists; hands a session over once it does. Rejects with the
 * core's reason when the bot could not be made (the dialog shows it); anything after that is the first screen's.
 */
export async function createBot(draft: NewBotDraft): Promise<Bot> {
	const store = useBotsStore.getState();
	const name = draft.name.trim();
	const template = draft.template;
	// The templates' souls and skills load with a template's create only: Sidebar.tsx imports this module statically.
	const words = template ? await loadChunk(() => import("./bot-templates")) : null;
	const kickoff =
		template && words
			? words.templateKickoff(template.template)
			: draft.importFrom
				? importKickoff(draft.importFrom)
				: null;
	const where = draft.device ? { device: draft.device } : {};
	const reply = await store.command({
		action: "create",
		name,
		...where,
		...draft.avatar,
		...(template && words
			? {
					soul: words.templateSoul(template.template, name, draft.purpose?.trim() || template.line),
					skills: words.templateSkills(template.template),
					...(draft.device && template.template.routines.length ? { routines: template.template.routines } : {}),
				}
			: draft.purpose?.trim()
				? { purpose: draft.purpose.trim() }
				: {}),
		...(kickoff ? { kickoff } : {}),
	});
	const made = draft.device
		? reply.remote?.find(host => host.device === draft.device)?.bots.find(bot => bot.name === name)
		: reply.bots?.find(bot => bot.name === name);
	const bot =
		useBotsStore.getState().state.bots.find(known => known.name === name && known.device === draft.device) ??
		(made && draft.device ? { ...made, device: draft.device } : made);
	if (!bot) throw new Error(translate("bots.new.failed"));
	noteLaunch(bot.id, { tabId: null, start: "running" });
	const tabId = await openBotHome(bot);
	if (!tabId) {
		noteLaunch(bot.id, { tabId: null, start: "failed", error: translate("bots.launch.notStarted") });
		return bot;
	}
	noteLaunch(bot.id, { tabId, start: "done" });
	if (template && !draft.device)
		void saveRoutines(bot, template.template).catch(toastFailure(translate("bots.settings.saveFailed")));
	const handOver = draft.handOver;
	if (handOver)
		void whenBot(bot, known => known.home !== null).then(homed =>
			homed
				? useBotsStore
						.getState()
						.command({ action: "handTo", id: homed.id, session: handOver.tabId, text: handOver.text })
						.catch(toastFailure(translate("bots.hand.failed")))
				: undefined,
		);
	return bot;
}

/** Opens the bot's home chat (focusing the tab that holds it), or a first chat in its folder when it has none yet. */
export function openBotHome(
	bot: Pick<Bot, "id" | "folder" | "device">,
	draft?: string,
	rotate = false,
): Promise<string | null> {
	return openBotChat(bot, null, draft, bot.folder, rotate);
}

/**
 * Whether a local bot chat tab is live and owned by this window (`!asleep && !shared`): safe to focus directly
 * without Main adjudication. Dormant (`asleep`) or shared/hosted views must go through Main's `openBotChat`.
 */
export const isOwnedLocalBotTab = (tab: Pick<SessionTab, "status" | "shared"> | undefined): boolean =>
	tab !== undefined && tab.status !== "asleep" && !tab.shared;

/** The bot's home chat as last known here (`bot` itself, else the listed bot of that id on that device). */
function knownBotHome(bot: Pick<Bot, "id" | "device"> & Partial<Pick<Bot, "home">>): string | null {
	if (bot.home) return bot.home;
	return (
		useBotsStore.getState().state.bots.find(entry => entry.id === bot.id && entry.device === bot.device)?.home ?? null
	);
}

/** Resolves a path alias (case/separator/`/private` symlink) back to the exact registered path on `bot`. */
function registeredBotSession(
	bot: Pick<Bot, "id" | "device"> & Partial<Pick<Bot, "chatHome" | "home" | "sessions">>,
	session: string,
): string {
	const known =
		useBotsStore.getState().state.bots.find(entry => entry.id === bot.id && entry.device === bot.device) ?? bot;
	const candidates = [known.chatHome, known.home, ...(known.sessions ?? [])].filter((path): path is string =>
		Boolean(path),
	);
	return (
		candidates.find(path => path === session) ?? candidates.find(path => sameSessionPath(path, session)) ?? session
	);
}

/**
 * Opens one of the bot's chats, or a new one in its folder (`session` null); `draft` waits in its composer. A paired
 * host's bot chats on that host, as a tab of it (the way its sessions open); while the host is offline nothing opens and
 * a notice says so: the chat lives there.
 */
export async function openBotChat(
	bot: Pick<Bot, "id" | "folder" | "device"> & Partial<Pick<Bot, "chatHome" | "home" | "sessions">>,
	session: string | null,
	draft?: string,
	cwd = bot.folder,
	rotate = false,
): Promise<string | null> {
	if (bot.device) {
		const host = useRemoteStore.getState().state?.hosts.find(known => known.deviceId === bot.device);
		if (host?.state !== "online") {
			const kept = useBotsStore.getState().state.remote?.find(copy => copy.device === bot.device)?.name;
			toast({
				variant: "warning",
				message: translate("bots.remote.offlineChat", { device: host?.name ?? kept ?? "" }),
			});
			return null;
		}
	}
	const tabs = useTabsStore.getState();
	const localBot = !bot.device && !webRuntime();
	const pathOptions = sessionPathOptionsForDevice(bot.device);
	// The home chat already open in a tab is focused at once: no round trip to its host's `homeChat` first.
	const home = session === null && !rotate ? knownBotHome(bot) : null;
	const wanted = session ?? home;
	const held = wanted ? findSessionTab(tabs.tabs, wanted, bot.device, pathOptions) : undefined;
	// Home must resolve the current account again after a failed launch or an account reset.
	const retryHome = home !== null && (held?.needsAccount || held?.status === "error" || held?.status === "exited");
	let tabId: string | null = held && !retryHome && (!localBot || isOwnedLocalBotTab(held)) ? held.id : null;
	if (tabId) {
		await focusSessionTab(tabId);
	} else {
		const registered = localBot && session ? registeredBotSession(bot, session) : session;
		const where = bot.device ? { device: bot.device } : localBot ? { localBot: bot.id } : {};
		tabId = await tabs.openTab(
			registered
				? {
						cwd,
						sessionPath: registered,
						kind: "agent",
						...where,
						...(!localBot && isNativeSessionId(registered) ? { botHome: { id: bot.id, rotate: false } } : {}),
					}
				: { cwd, botHome: { id: bot.id, rotate }, ...where },
		);
	}
	if (tabId) {
		if (rotate) syncBotFeed(bot.device ?? null, true);
		useUiStore.getState().closeDestination();
		if (drawerModeNow()) useUiStore.setState({ sidebarVisible: false });
		if (draft) handToTab(tabId, { text: draft, mode: "append" });
	}
	return tabId;
}
