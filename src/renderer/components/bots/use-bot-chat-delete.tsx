import { useState } from "react";
import type { Bot } from "../../../shared/bots";
import { nativeDeleteTargetOf } from "../../../shared/native-session";
import { findSessionTab, sameSessionPath } from "../../../shared/session-path-match";
import { botChatTarget, replacementChat } from "../../lib/bot-session";
import { useT } from "../../lib/i18n";
import {
	botChatSwitched,
	botOfSession,
	currentBotChat,
	hasBotChatAlias,
	syncBotFeed,
	useBotsStore,
} from "../../stores/bots";
import { summariesOf, useHostedSessionsStore } from "../../stores/hosted-sessions";
import { sessionPathOptionsForDevice } from "../../stores/remote";
import type { SessionStore } from "../../stores/session";
import { sessionListFeed } from "../../stores/session-list";
import { sessionRuntimeStore } from "../../stores/session-runtime-context";
import { type SessionTab, useTabsStore } from "../../stores/tabs";
import { toast } from "../../stores/toast";
import { ConfirmDialog } from "../common";
import { toastFailure } from "./bot-launch";

export function isChatBusy(sessionPath: string, device: string | undefined): boolean {
	const pathOptions = sessionPathOptionsForDevice(device);
	const { tabs } = useTabsStore.getState();
	const bot = botOfSession(useBotsStore.getState().state.bots, sessionPath, device, pathOptions);
	const target =
		bot && hasBotChatAlias(bot, sessionPath) ? botChatTarget(tabs, bot, sessionPath, pathOptions) : undefined;
	const path = target?.path ?? sessionPath;
	const tab = target?.tab ?? findSessionTab(tabs, path, device, pathOptions);
	return isBotRowBusy(path, device, tab);
}

export function isBotRowBusy(path: string, device: string | undefined, tab: SessionTab | undefined) {
	const pathOptions = sessionPathOptionsForDevice(device);
	if (tab) {
		if (tab.status === "running" || tab.compacting === true) return true;
		const runtime = sessionRuntimeStore<SessionStore>(tab.id, "session")?.getState();
		if (runtime?.isStreaming || runtime?.isCompacting) return true;
	}
	return summariesOf(useHostedSessionsStore.getState(), device).some(
		entry =>
			(entry.status === "running" || !!entry.ask) &&
			(sameSessionPath(entry.sessionPath, path, pathOptions) ||
				sameSessionPath(entry.sessionPath, tab?.sessionPath, pathOptions)),
	);
}

interface Target {
	bot: Bot;
	path: string;
	title: string;
}

/** Both menus confirm the same chat, even if the user switches bot or the tab closes meanwhile. */
export function useBotChatDelete() {
	const t = useT();
	const [target, setTarget] = useState<(Target & { tabId?: string; inFeed: boolean }) | null>(null);
	const failed = () => toast({ variant: "error", message: t("bots.chats.deleteFailed") });
	const askDelete = (row: Target) => {
		const current = currentBotChat(row.bot, row.path);
		if (!current) return failed();
		setTarget({ ...row, bot: current.bot, path: current.path, tabId: current.tab?.id, inFeed: current.inFeed });
	};
	const remove = async (asked: NonNullable<typeof target>) => {
		const current = currentBotChat(asked.bot, asked.path);
		if (!current || (asked.inFeed && !current.inFeed) || botChatSwitched(asked.bot, asked.path, asked.tabId))
			return failed();
		const { bot, path, tab } = current;
		const { device } = bot;
		const options = sessionPathOptionsForDevice(device);
		if (asked.tabId && tab?.id !== asked.tabId) {
			if (current.aliased && tab) return failed();
			// A reused tab no longer owns the saved file. Only the confirmed file may be deleted.
			if (useTabsStore.getState().tabs.some(other => other.id === asked.tabId)) {
				const { sessions } = sessionListFeed("global", device).store.getState();
				if (current.aliased || !sessions.some(row => sameSessionPath(row.path, path, options))) return failed();
			}
		}
		const warnHome = () => toast({ variant: "warning", message: t("bots.chats.homeStays") });
		const warnBusy = () => toast({ variant: "warning", message: t("bots.chats.running") });
		if (current.home) return warnHome();
		if (isChatBusy(path, device)) return warnBusy();
		// The handle may still describe the previous provider ID even after the path changed.
		const handle = tab?.resumeHandle;
		const staleHandle = handle && typeof handle === "object" && "nativeId" in handle && handle.nativeId !== path;
		const owner = nativeDeleteTargetOf(path, !staleHandle ? tab : undefined);
		// After releasing a direct B tab, a separate A tab that was already open
		// must not become B's owner. A new alias tab still makes the target ambiguous.
		const previous = new Map<string, string>();
		if (tab && current.aliased) {
			for (const other of useTabsStore.getState().tabs) {
				if (other.device !== device || !other.sessionPath || other.ghost) continue;
				if (sameSessionPath(replacementChat(bot, other.sessionPath, options), path, options))
					previous.set(other.id, other.sessionPath);
			}
		}
		if (!(await useTabsStore.getState().closeDeletedSession(path, tab?.id, { rejectIfBusy: true }))) {
			if (isChatBusy(path, device)) return warnBusy();
			if (current.aliased) failed();
			return;
		}
		// Releasing the tab can yield to a new feed or a new owner. Never
		// redirect a confirmed delete to an ID that changed during that wait.
		const { tabs } = useTabsStore.getState();
		const remaining = previous.size
			? tabs.filter(other => !sameSessionPath(previous.get(other.id), other.sessionPath, options))
			: tabs;
		const after = currentBotChat(bot, path, { tabs: remaining });
		if (!after || (current.inFeed && !after.inFeed) || botChatSwitched(bot, path, tab?.id)) return failed();
		if (after.aliased && after.tab && after.tab.id !== tab?.id) return failed();
		if (after.home) return warnHome();
		if (after.aliased && isBotRowBusy(path, device, after.tab)) return warnBusy();
		await sessionListFeed("global", device).deleteSession(path, owner);
		// Unwritten and closed chats can exist only in the bot feed. Refresh this owner even if its push was lost.
		syncBotFeed(device ?? null, true);
	};
	const deleteDialog = (
		<ConfirmDialog
			confirmLabel={t("bots.chats.delete")}
			consequence={t("bots.chats.deleteMessage", { title: target?.title ?? "" })}
			onCancel={() => setTarget(null)}
			onConfirm={() => {
				setTarget(null);
				if (target) void remove(target).catch(toastFailure(t("bots.chats.deleteFailed")));
			}}
			open={target !== null}
			title={t("bots.chats.deleteTitle")}
		/>
	);
	return { askDelete, deleteDialog };
}
