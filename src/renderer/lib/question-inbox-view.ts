import type { Bot, Item } from "../../shared/bots";
import { findSessionTab, sameSessionPath } from "../../shared/session-path-match";
import { isUnsavedSession, type SessionSummary, unsavedSessionKey } from "../../shared/session-summary";
import { isOwnedLocalBotTab, openBotChat } from "../components/bots/bot-launch";
import { botPageKey, openBotPage } from "../components/bots/bot-page";
import { botChatHome } from "../components/bots/bot-view";
import { botOfSession, isRegisteredBotSession, useBotsStore } from "../stores/bots";
import { type ExtensionUiStore, isUserBlockingRequest, useExtensionUiStore } from "../stores/extension-ui";
import { selectInlineQuestion } from "../stores/inline-questions";
import { sessionPathOptionsForDevice } from "../stores/remote";
import { focusedSessionRuntime, sessionRuntimeStore } from "../stores/session-runtime-context";
import { focusSessionTab, type SessionTab, useTabsStore } from "../stores/tabs";
import { toast } from "../stores/toast";
import { useUiStore } from "../stores/ui";
import { webRuntime } from "../web/runtime";
import { translate } from "./i18n";
import type { QuestionRow } from "./question-inbox";

/** The builder orders projects, askers, then oldest known ask. This projection preserves that order. */
export function groupQuestions(rows: readonly QuestionRow[]) {
	const projects = new Map<
		string,
		{ project: string; askers: Map<string, { key: string; asker: string; rows: QuestionRow[] }> }
	>();
	for (const row of rows) {
		const session = "session" in row ? row.session : undefined;
		const folder = session?.cwd ?? row.bot?.folder ?? "";
		const projectKey = JSON.stringify([row.device, folder]);
		let project = projects.get(projectKey);
		if (!project) {
			project = { project: row.project, askers: new Map() };
			projects.set(projectKey, project);
		}
		const botId = row.bot?.id ?? (row.source === "item" ? row.item.bot : undefined);
		const key = JSON.stringify([row.device, botId ? "bot" : "session", botId ?? session?.sessionPath]);
		let group = project.askers.get(key);
		if (!group) {
			group = { key, asker: row.asker, rows: [] };
			project.askers.set(key, group);
		}
		group.rows.push(row);
	}
	return Array.from(projects, ([key, { project, askers }]) => ({ key, project, askers: [...askers.values()] }));
}

/** What opening a question's chat needs of it: an open row of the inbox, or one of its history. */
export type QuestionPlace = { device?: string; bot?: Bot } & (
	| { source: "item"; item: Pick<Item, "id" | "bot" | "session"> }
	| {
			source: "ask" | "approval";
			session: Pick<SessionSummary, "sessionPath" | "cwd" | "kind">;
			requestId?: string;
			localTabId?: string;
	  }
	| { source: "access"; bot: Bot; key?: string }
);

async function openSessionAsk(row: Extract<QuestionPlace, { source: "ask" | "approval" }>): Promise<void> {
	const { session, device } = row;
	const tabs = useTabsStore.getState();
	const pathOptions = sessionPathOptionsForDevice(device);
	const unsaved = isUnsavedSession(session);
	const ownsQuestion = (entry: SessionTab) =>
		!entry.ghost &&
		entry.device === device &&
		sameSessionPath(entry.sessionPath ?? unsavedSessionKey(entry.id), session.sessionPath, pathOptions);
	const local = row.localTabId ? tabs.tabs.find(entry => entry.id === row.localTabId) : undefined;
	const localTab = local && ownsQuestion(local) ? local : undefined;
	const tab = localTab ?? tabs.tabs.find(ownsQuestion);
	const localDesktop = !device && !webRuntime();
	const bots = useBotsStore.getState().state.bots;
	// Authoritative bot identity:
	// - Saved sessions: registered bot chat path (`home`, `chatHome`, `sessions`, matched via `sameSessionPath`),
	//   or Main's authoritative `tab.botChatId` if the bots list has not loaded yet.
	// - Unsaved sessions (`tab:...`): ONLY Main's authoritative `tab.botChatId` (never guessing from raw folder string),
	//   falling back to `{ id: botChatId, folder }` when the bots list is empty/unloaded so Main still adjudicates.
	const authoritativeFallback = tab?.botChatId
		? { id: tab.botChatId, folder: tab.cwd || session.cwd, device }
		: undefined;
	const registeredBot = !unsaved
		? row.bot && row.bot.device === device && isRegisteredBotSession(row.bot, session.sessionPath, pathOptions)
			? row.bot
			: (botOfSession(bots, session.sessionPath, device, pathOptions) ?? authoritativeFallback)
		: undefined;
	const unsavedLocalBot =
		localDesktop && unsaved && tab?.botChatId
			? row.bot?.id === tab.botChatId
				? row.bot
				: (bots.find(b => b.device === undefined && b.id === tab.botChatId) ?? authoritativeFallback)
			: undefined;
	// A pane can receive a question before its tab is listed. Never use this fallback for a reused or ghost tab.
	const unlisted =
		!local &&
		!device &&
		row.localTabId === tabs.activeTabId &&
		session.sessionPath === unsavedSessionKey(row.localTabId);
	if (row.localTabId && row.requestId && (localTab || unlisted)) {
		const unownedBotTab =
			localDesktop &&
			(registeredBot !== undefined || unsavedLocalBot !== undefined) &&
			!isOwnedLocalBotTab(localTab);
		if (!unownedBotTab) {
			const store =
				sessionRuntimeStore<ExtensionUiStore>(row.localTabId, "extensionUi") ??
				(row.localTabId === tabs.activeTabId && !focusedSessionRuntime() ? useExtensionUiStore : null);
			if (unlisted) {
				const ui = store?.getState();
				if (!ui?.pendingRequests.some(req => req.id === row.requestId && isUserBlockingRequest(ui, req))) return;
			}
			store?.setState({ selectedRequestId: row.requestId });
			await focusSessionTab(row.localTabId);
			return;
		}
	}
	if (registeredBot && (localDesktop ? !isOwnedLocalBotTab(tab) : !tab)) {
		const tabId = await openBotChat(registeredBot, session.sessionPath, undefined, session.cwd);
		if (row.requestId && tabId)
			sessionRuntimeStore<ExtensionUiStore>(tabId, "extensionUi")?.setState({ selectedRequestId: row.requestId });
		return;
	}
	if (unsavedLocalBot && !isOwnedLocalBotTab(tab)) {
		// Unsaved shared/asleep bot tab (identified authoritatively by `botChatId`): never bypass Main with direct
		// `switchTab`; route through Main's pending bot-chat adjudicator (`session = null`).
		const tabId = await openBotChat(unsavedLocalBot, null, undefined, session.cwd);
		if (row.requestId && tabId)
			sessionRuntimeStore<ExtensionUiStore>(tabId, "extensionUi")?.setState({ selectedRequestId: row.requestId });
		return;
	}
	if (!tab && unsaved) {
		toast({ variant: "warning", message: translate("inbox.unsaved") });
		return;
	}
	useUiStore.getState().closeDestination();
	const tabId =
		tab?.id ??
		(await tabs.openTab({ sessionPath: session.sessionPath, cwd: session.cwd, kind: session.kind, device }));
	if (tab) await tabs.switchTab(tab.id);
	if (row.requestId && tabId)
		sessionRuntimeStore<ExtensionUiStore>(tabId, "extensionUi")?.setState({ selectedRequestId: row.requestId });
}

/**
 * Jumps straight into the chat that owns this question: a bot item's question opens beside it in the side panel, on
 * that item with its quick replies and reply box (`showBotItemInPanel`); a connector access request is selected in the
 * chat's card above the composer. Falls back to the bot's page only when the question has no chat yet.
 */
export async function openQuestionInChat(row: QuestionPlace): Promise<void> {
	if (row.source === "ask" || row.source === "approval") {
		await openSessionAsk(row);
		return;
	}
	const tabs = useTabsStore.getState();
	const pathOptions = sessionPathOptionsForDevice(row.device);
	const sessionPath =
		row.source === "item"
			? row.item.session || (row.bot ? botChatHome(row.bot) : null)
			: row.bot
				? botChatHome(row.bot)
				: null;
	if (!sessionPath) {
		await openInboxRow(row);
		return;
	}
	// Asked for before the chat shows, so the panel opens on the item as its chat becomes the one it follows.
	if (row.source === "item") {
		const { showBotItemInPanel } = await import("../components/bots/items/item-place");
		showBotItemInPanel({ id: row.item.bot, device: row.device }, row.item.id);
	}
	const select = (tabId: string | null | undefined) => {
		if (tabId && row.source === "access" && row.key) selectInlineQuestion(tabId, row.key, true);
	};
	const existing = findSessionTab(tabs.tabs, sessionPath, row.device, pathOptions);
	const registeredBot = row.bot !== undefined && isRegisteredBotSession(row.bot, sessionPath, pathOptions);
	const registeredLocalBot = registeredBot && !row.device && !webRuntime();
	if (existing && (!registeredLocalBot || isOwnedLocalBotTab(existing))) {
		select(existing.id);
		await focusSessionTab(existing.id);
		return;
	}
	if (row.bot && (registeredBot || row.device !== undefined || webRuntime() !== null)) {
		select(await openBotChat(row.bot, sessionPath));
		return;
	}
	useUiStore.getState().closeDestination();
	select(
		await tabs.openTab({
			sessionPath,
			cwd: row.bot?.folder ?? "",
			kind: "agent",
			device: row.device,
		}),
	);
}

export async function openInboxRow(row: QuestionPlace): Promise<void> {
	if (row.source === "item" || row.source === "access") {
		if (row.source === "access") {
			const { openItem } = await import("../components/bots/items/item-store");
			openItem(botPageKey(row.bot.id, row.bot.device), null);
			openBotPage(row.bot.id, "items", row.bot.device);
		} else {
			// Keep the item page and its draft/answer code out of the first-screen badge.
			const { showBotItem } = await import("../components/bots/items/item-place");
			showBotItem({ id: row.item.bot, device: row.device }, row.item.id);
		}
		return;
	}
	await openSessionAsk(row);
}
