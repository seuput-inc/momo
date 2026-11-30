import { findSessionTab, sameSessionPath } from "../../shared/session-path-match";
import { isUnsavedSession, unsavedSessionKey } from "../../shared/session-summary";
import { isOwnedLocalBotTab, openBotChat } from "../components/bots/bot-launch";
import { openBotPage } from "../components/bots/bot-page";
import { botChatHome } from "../components/bots/bot-view";
import { type ExtensionUiStore, useExtensionUiStore } from "../stores/extension-ui";
import { selectInlineQuestion } from "../stores/inline-questions";
import { focusedSessionRuntime, sessionRuntimeStore } from "../stores/session-runtime-context";
import { focusSessionTab, useTabsStore } from "../stores/tabs";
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

async function openSessionAsk(row: Extract<QuestionRow, { source: "ask" | "approval" }>): Promise<void> {
	const { session, device } = row;
	const tabs = useTabsStore.getState();
	const localBot = row.bot !== undefined && !device && !webRuntime();
	if (row.localTabId && row.requestId) {
		const localTab = tabs.tabs.find(entry => !entry.ghost && entry.id === row.localTabId);
		if (!localBot || isOwnedLocalBotTab(localTab)) {
			const store =
				sessionRuntimeStore<ExtensionUiStore>(row.localTabId, "extensionUi") ??
				(row.localTabId === tabs.activeTabId && !focusedSessionRuntime() ? useExtensionUiStore : null);
			store?.setState({ selectedRequestId: row.requestId });
			await focusSessionTab(row.localTabId);
			return;
		}
	}
	const tab = tabs.tabs.find(
		entry =>
			!entry.ghost &&
			entry.device === device &&
			sameSessionPath(entry.sessionPath ?? unsavedSessionKey(entry.id), session.sessionPath),
	);
	if (localBot && row.bot && !isOwnedLocalBotTab(tab) && !isUnsavedSession(session)) {
		const tabId = await openBotChat(row.bot, session.sessionPath, undefined, session.cwd);
		if (row.requestId && tabId)
			sessionRuntimeStore<ExtensionUiStore>(tabId, "extensionUi")?.setState({ selectedRequestId: row.requestId });
		return;
	}
	if (!tab && isUnsavedSession(session)) {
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
 * Jumps straight into the chat that owns this question, with its inline question card selected & visible.
 * Falls back to the bot's page only when an item/access question has no associated chat session yet.
 */
export async function openQuestionInChat(row: QuestionRow): Promise<void> {
	if (row.source === "ask" || row.source === "approval") {
		await openSessionAsk(row);
		return;
	}
	const tabs = useTabsStore.getState();
	const sessionPath =
		row.source === "item"
			? row.item.session || (row.bot ? botChatHome(row.bot) : null)
			: row.bot
				? botChatHome(row.bot)
				: null;
	const existing = findSessionTab(tabs.tabs, sessionPath, row.device);
	const localBot = row.bot !== undefined && !row.device && !webRuntime();
	if (existing && (!localBot || isOwnedLocalBotTab(existing))) {
		selectInlineQuestion(existing.id, row.key, true);
		await focusSessionTab(existing.id);
		return;
	}
	if (row.bot && sessionPath) {
		const tabId = await openBotChat(row.bot, sessionPath);
		if (tabId) selectInlineQuestion(tabId, row.key, true);
		return;
	}
	if (sessionPath) {
		useUiStore.getState().closeDestination();
		const tabId = await tabs.openTab({
			sessionPath,
			cwd: row.bot?.folder ?? "",
			kind: "agent",
			device: row.device,
		});
		if (tabId) selectInlineQuestion(tabId, row.key, true);
		return;
	}
	await openInboxRow(row);
}

export async function openInboxRow(row: QuestionRow): Promise<void> {
	if (row.source === "item" || row.source === "access") {
		if (row.source === "access") openBotPage(row.bot.id, "activity", row.bot.device);
		else {
			// Keep the item page and its draft/answer code out of the first-screen badge.
			const { showBotItem } = await import("../components/bots/items/item-place");
			showBotItem({ id: row.item.bot, device: row.device }, row.item.id);
		}
		return;
	}
	await openSessionAsk(row);
}
