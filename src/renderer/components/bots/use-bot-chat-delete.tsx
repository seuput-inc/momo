import { useState } from "react";
import type { Bot } from "../../../shared/bots";
import { nativeDeleteTargetOf } from "../../../shared/native-session";
import { findSessionTab, sameSessionPath } from "../../../shared/session-path-match";
import { findBotChatTab, replacementChat } from "../../lib/bot-session";
import { useT } from "../../lib/i18n";
import { botOfSession, syncBotFeed, useBotsStore } from "../../stores/bots";
import { summariesOf, useHostedSessionsStore } from "../../stores/hosted-sessions";
import { sessionPathOptionsForDevice } from "../../stores/remote";
import type { SessionStore } from "../../stores/session";
import { sessionListFeed } from "../../stores/session-list";
import { sessionRuntimeStore } from "../../stores/session-runtime-context";
import { useTabsStore } from "../../stores/tabs";
import { toast } from "../../stores/toast";
import { ConfirmDialog } from "../common";
import { toastFailure } from "./bot-launch";

export function isChatBusy(sessionPath: string, device: string | undefined): boolean {
	const pathOptions = sessionPathOptionsForDevice(device);
	const { tabs } = useTabsStore.getState();
	const bot = botOfSession(useBotsStore.getState().state.bots, sessionPath, device, pathOptions);
	const path = (bot && replacementChat(bot, sessionPath)) ?? sessionPath;
	const tab = bot ? findBotChatTab(tabs, bot, path, pathOptions) : findSessionTab(tabs, path, device, pathOptions);
	if (tab) {
		if (tab.status === "running" || tab.compacting === true) return true;
		const runtime = sessionRuntimeStore<SessionStore>(tab.id, "session")?.getState();
		if (runtime?.isStreaming || runtime?.isCompacting) return true;
	}
	const summary = summariesOf(useHostedSessionsStore.getState(), device).find(entry =>
		sameSessionPath(entry.sessionPath, path, pathOptions),
	);
	return summary?.status === "running" || !!summary?.ask;
}

interface Target {
	bot: Bot;
	path: string;
	title: string;
}

/** Both menus confirm the same chat, even if the user switches bot or the tab closes meanwhile. */
export function useBotChatDelete() {
	const t = useT();
	const [target, askDelete] = useState<Target | null>(null);
	const remove = async ({ bot, path }: Target) => {
		const { device } = bot;
		const options = sessionPathOptionsForDevice(device);
		const isHome = () => {
			const current = useBotsStore.getState().state.bots.find(row => row.device === device && row.id === bot.id);
			return sameSessionPath(path, (current ?? bot).home, options);
		};
		if (isHome()) return toast({ variant: "warning", message: t("bots.chats.homeStays") });
		if (isChatBusy(path, device)) return toast({ variant: "warning", message: t("bots.chats.running") });

		const tabs = useTabsStore.getState();
		const tab = findSessionTab(tabs.tabs, path, device, options);
		const owner = nativeDeleteTargetOf(path, tab);
		if (!(await tabs.closeDeletedSession(path, tab?.id, { rejectIfBusy: true }))) {
			if (isChatBusy(path, device)) toast({ variant: "warning", message: t("bots.chats.running") });
			return;
		}
		if (isHome()) return toast({ variant: "warning", message: t("bots.chats.homeStays") });
		await sessionListFeed("global", device).deleteSession(path, owner);
		// Unwritten and closed chats can exist only in the bot feed. Refresh this owner even if its push was lost.
		syncBotFeed(device ?? null, true);
	};
	const deleteDialog = (
		<ConfirmDialog
			confirmLabel={t("bots.chats.delete")}
			consequence={t("bots.chats.deleteMessage", { title: target?.title ?? "" })}
			onCancel={() => askDelete(null)}
			onConfirm={() => {
				askDelete(null);
				if (target) void remove(target).catch(toastFailure(t("bots.chats.deleteFailed")));
			}}
			open={target !== null}
			title={t("bots.chats.deleteTitle")}
		/>
	);
	return { askDelete, deleteDialog };
}
