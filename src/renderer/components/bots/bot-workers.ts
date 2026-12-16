/**
 * Host-authoritative worker helpers shared across local and paired-remote bot views (#140):
 * reading workers from one canonical field (falling back to legacy `workerLinks` only for older hosts),
 * resolving item titles, opening a worker session on its host, and stopping a running worker through `momo-core`.
 */
import type { Bot, BotWorker } from "../../../shared/bots";
import { isNativeSessionId } from "../../../shared/native-session";
import { findSessionTab, sameSessionPath } from "../../../shared/session-path-match";
import { translate } from "../../lib/i18n";
import { useBotsStore } from "../../stores/bots";
import { sessionPathOptionsForDevice, useRemoteStore } from "../../stores/remote";
import { sessionListFeed } from "../../stores/session-list";
import { useTabsStore } from "../../stores/tabs";
import { toast } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";

export type WorkerLinkLike = Pick<BotWorker, "session"> & Partial<BotWorker>;

/** Unified worker list for a bot: canonical `workers`, falling back to `workerLinks` only for older hosts. */
export function botWorkersOf(bot: Pick<Bot, "workers" | "workerLinks">): readonly WorkerLinkLike[] {
	return bot.workers ?? bot.workerLinks ?? [];
}

/** Whether `session` is a session identifier that `tab.open` can attach to or resume on its host. */
export function isOpenableSessionRef(session: string): boolean {
	return (
		session.includes("/") ||
		session.includes("\\") ||
		session.startsWith("momo-journal:") ||
		session.startsWith("momo-live:") ||
		session.startsWith("momo-wsl:") ||
		session.startsWith("direct:") ||
		isNativeSessionId(session)
	);
}

/** The worker's display title: its host-resolved item title first, then legacy item link, then its session title. */
export function workerDisplayTitle(
	worker: Pick<BotWorker, "title" | "itemNumber" | "itemTitle">,
	fallbackItemTitle: string | undefined,
	untitled: string,
): string {
	if (worker.itemNumber !== undefined) {
		return worker.itemTitle ? `#${worker.itemNumber} ${worker.itemTitle}` : `#${worker.itemNumber}`;
	}
	return fallbackItemTitle || worker.title || untitled;
}

type WorkerOpenTarget =
	| { kind: "switch"; tabId: string }
	| { kind: "open"; cwd: string; sessionPath: string; device?: string };

type OpenableWorker = Pick<BotWorker, "session" | "device" | "cwd" | "tabId">;

/**
 * Resolves how this window can open `worker` on the computer it runs on: its own when its bot's host named one, else
 * the host. The host's path for it would name another session on any other computer.
 */
export function resolveWorkerOpenTarget(worker: OpenableWorker, bot: Pick<Bot, "device">): WorkerOpenTarget | null {
	const tabs = useTabsStore.getState().tabs;
	const device = worker.device ?? bot.device;
	const pathOptions = sessionPathOptionsForDevice(device);

	if (!bot.device) {
		// This computer holds the tab, whichever computer its session runs on.
		if (worker.tabId) {
			const existing = tabs.find(tab => tab.device === device && tab.id === worker.tabId);
			if (existing || !isOpenableSessionRef(worker.session)) return { kind: "switch", tabId: worker.tabId };
		}
		const held = findSessionTab(tabs, worker.session, device, pathOptions);
		if (held) return { kind: "switch", tabId: held.id };
		if (isOpenableSessionRef(worker.session))
			return { kind: "open", cwd: worker.cwd, sessionPath: worker.session, ...(device && { device }) };
		return null;
	}

	// A third computer this one is not paired with cannot be reached from here.
	if (worker.device && !useRemoteStore.getState().state?.hosts.some(host => host.deviceId === worker.device))
		return null;

	// Paired host: never confuse the host's `worker.tabId` with a local window tab id.
	const held = findSessionTab(tabs, worker.session, device, pathOptions);
	if (held) return { kind: "switch", tabId: held.id };

	// Check its live session list for a matching `sessionRef` (covers unsaved `momo-live:` tabs).
	const hostRows = sessionListFeed("global", device).store.getState().sessions;
	const matchedRow = hostRows.find(
		row =>
			sameSessionPath(row.path, worker.session, pathOptions) ||
			sameSessionPath(row.viewPath, worker.session, pathOptions) ||
			sameSessionPath(row.sessionRef, worker.session, pathOptions) ||
			(worker.tabId !== undefined && row.ownerTabId === worker.tabId),
	);
	if (matchedRow) {
		const ref = matchedRow.sessionRef ?? matchedRow.path;
		const heldByRef = findSessionTab(tabs, ref, device, pathOptions);
		if (heldByRef) return { kind: "switch", tabId: heldByRef.id };
		return { kind: "open", cwd: worker.cwd || matchedRow.cwd, sessionPath: ref, device };
	}

	if (isOpenableSessionRef(worker.session)) {
		return { kind: "open", cwd: worker.cwd, sessionPath: worker.session, device };
	}
	return null;
}

export function canOpenWorker(worker: OpenableWorker, bot: Pick<Bot, "device">): boolean {
	return resolveWorkerOpenTarget(worker, bot) !== null;
}

/** Opens a worker's session on the computer it runs on (local switch/open or paired remote tab view/resume). */
export function openBotWorker(worker: OpenableWorker, bot: Pick<Bot, "device">): void {
	const device = worker.device ?? bot.device;
	if (device) {
		const host = useRemoteStore.getState().state?.hosts.find(known => known.deviceId === device);
		if (host && host.state !== "online") {
			const kept = useBotsStore.getState().state.remote?.find(copy => copy.device === device)?.name;
			toast({
				variant: "warning",
				message: translate("bots.remote.offlineChat", { device: host.name ?? kept ?? "" }),
			});
			return;
		}
	}
	const target = resolveWorkerOpenTarget(worker, bot);
	if (!target) return;
	useUiStore.getState().closeDestination();
	const tabs = useTabsStore.getState();
	if (target.kind === "switch") {
		void tabs.switchTab(target.tabId).catch(() => {});
	} else {
		void tabs
			.openTab({
				cwd: target.cwd,
				sessionPath: target.sessionPath,
				kind: "agent",
				...(target.device ? { device: target.device } : {}),
			})
			.catch(() => {});
	}
}

/**
 * Stops a running worker on its host (local or paired peer) through the single `stopWorker` command. One that runs on
 * another computer than its bot is named by its tab: its path may be a session of the bot's computer too.
 */
export async function stopBotWorker(
	worker: Pick<BotWorker, "session" | "device" | "tabId">,
	bot: Pick<Bot, "id" | "device">,
): Promise<void> {
	await useBotsStore.getState().command({
		action: "stopWorker",
		id: bot.id,
		session: (worker.device && worker.tabId) || worker.session,
		...(bot.device ? { device: bot.device } : {}),
	});
}
