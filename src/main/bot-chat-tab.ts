/** Reference fixture for the simulated managers in sidecar-pool.test.ts.
 * Production acquires a bot through the core pool in pool/windows.rs. */
import { z } from "zod";
import type { IpcSpawnTabResult } from "../shared/ipc-types";
import type { AgentControlRuntime } from "./agent-control/host";
import type { SidecarPool } from "./sidecar-pool";
import { nextSnowflake } from "./snowflake";
import { type ClientWindow, isWebWindow } from "./web/client-window";

type Result = IpcSpawnTabResult | null;
const occupied: IpcSpawnTabResult = { tabId: null, refusal: "bot-chat-occupied" };
const request = z.object({ botId: z.string().min(1), sessionPath: z.string().min(1).nullable() }).strict();

interface BotChatTabs {
	resolve: AgentControlRuntime["botChatLaunch"];
	pool: Pick<SidecarPool, "sessionOwner" | "sidecarOf" | "attachViewer" | "pendingBotChat" | "acquireBotChat"> &
		Partial<Pick<SidecarPool, "whenSessionExited" | "sessionOwnerIsLive" | "releaseTab" | "announceClosed">>;
	hosted(path: string): boolean;
	ownedElsewhere(path: string): Promise<boolean>;
	legacy(win: ClientWindow, cwd: string, sessionPath: string): Promise<Result>;
}

/** Only this computer's Bots UI has this entry point. The resolver, not the page, chooses the folder and launch. */
export function localBotChatOpener({ resolve, pool, hosted, ownedElsewhere, legacy }: BotChatTabs) {
	const creating = new Map<string, Promise<Result>>();
	function show(win: ClientWindow, tabId: string, cwd?: string): Result {
		return !win.isDestroyed() && pool.attachViewer(win, tabId) ? { tabId, cwd, attached: true } : null;
	}

	async function open(win: ClientWindow, id: string, path: string | null): Promise<Result> {
		const { botId, cwd, sessionPath, botChatPort } = await resolve(id, path);
		if (win.isDestroyed()) return null;
		if (botId === null) return sessionPath ? legacy(win, cwd, sessionPath) : null;
		if (sessionPath) {
			const ownerOf = () => pool.sessionOwner(sessionPath);
			const held = () => ownerOf()?.tabId;
			// Focusing a live non-bot-lane tab already open in THIS window never promotes it to a bot
			// lane, while avoiding false "open elsewhere" refusals when clicking that session again
			// (e.g. after a layout restore, sidecar restart, or symlink/case path alias).
			const sameWindowOwned = (
				owner: { tabId: string; winId: number },
				sidecar: ReturnType<typeof pool.sidecarOf>,
			): Result =>
				owner.winId === win.webContents.id &&
				pool.sidecarOf(owner.tabId) === sidecar &&
				held() === owner.tabId &&
				!hosted(sessionPath)
					? { tabId: null, ownerTabId: owner.tabId, ownerWinId: owner.winId, refusal: "owned" }
					: occupied;
			const existing = ownerOf();
			let dormantTab: { tabId: string; sidecar: ReturnType<typeof pool.sidecarOf> } | null = null;
			if (existing) {
				const sidecar = pool.sidecarOf(existing.tabId);
				const live = await sidecar?.currentBotChatId?.();
				if (win.isDestroyed()) return null;
				if (
					live === botId &&
					pool.sidecarOf(existing.tabId) === sidecar &&
					held() === existing.tabId &&
					!hosted(sessionPath)
				)
					return show(win, existing.tabId, cwd);
				// A restored-from-layout or hibernated sleeping tab has no live omp process and can never
				// regain a bot grant on wake. Verify the external stock lease FIRST before releasing that
				// dormant shell so a genuinely external owner never causes destructive tab removal.
				if (
					sidecar?.status === "asleep" &&
					existing.winId === win.webContents.id &&
					pool.sessionOwnerIsLive?.(sessionPath) === false &&
					!hosted(sessionPath)
				) {
					dormantTab = { tabId: existing.tabId, sidecar };
				} else {
					return sameWindowOwned(existing, sidecar);
				}
			}
			// Wait for any recently closed tab of this app on the same session to finish exiting so its
			// releasing OS lease is not mistaken for an external omp process.
			await pool.whenSessionExited?.(sessionPath);
			if (win.isDestroyed()) return null;
			const first = held();
			const probe = !first || first === dormantTab?.tabId;
			// A tab acquired during the lease probe also wins. No await between the last owner check and acquire.
			const external = probe ? await ownedElsewhere(sessionPath).catch(() => true) : false;
			if (win.isDestroyed()) return null;
			if (dormantTab) {
				if (external || hosted(sessionPath)) return occupied;
				const current = ownerOf();
				if (current) {
					const sidecar = pool.sidecarOf(current.tabId);
					if (
						current.tabId === dormantTab.tabId &&
						sidecar === dormantTab.sidecar &&
						sidecar?.status === "asleep" &&
						current.winId === win.webContents.id &&
						pool.sessionOwnerIsLive?.(sessionPath) === false &&
						pool.releaseTab?.(dormantTab.tabId)
					) {
						pool.announceClosed?.(win, dormantTab.tabId);
					} else {
						const live = await sidecar?.currentBotChatId?.();
						if (win.isDestroyed()) return null;
						return live === botId &&
							pool.sidecarOf(current.tabId) === sidecar &&
							held() === current.tabId &&
							!hosted(sessionPath)
							? show(win, current.tabId, cwd)
							: sameWindowOwned(current, sidecar);
					}
				}
			}
			const current = ownerOf();
			if (current) {
				const sidecar = pool.sidecarOf(current.tabId);
				const live = await sidecar?.currentBotChatId?.();
				if (win.isDestroyed()) return null;
				return live === botId &&
					pool.sidecarOf(current.tabId) === sidecar &&
					held() === current.tabId &&
					!hosted(sessionPath)
					? show(win, current.tabId, cwd)
					: sameWindowOwned(current, sidecar);
			}
			if (external || (first && first !== dormantTab?.tabId) || hosted(sessionPath)) return occupied;
		} else {
			const tab = pool.pendingBotChat(botId, botChatPort);
			if (tab) {
				const sidecar = pool.sidecarOf(tab);
				if ((await sidecar?.currentBotChatId?.()) === botId && pool.sidecarOf(tab) === sidecar)
					return show(win, tab, cwd);
				if (sidecar?.status === "starting") return occupied;
			}
		}
		if (win.isDestroyed()) return null;
		const tabId = nextSnowflake();
		const sidecar = pool.acquireBotChat(win, tabId, cwd, {
			botChatId: botId,
			botChatPort,
			...(sessionPath ? { botChatSessionPath: sessionPath } : {}),
		});
		return sidecar ? { tabId, cwd } : null;
	}

	return async (win: ClientWindow | null, payload: unknown): Promise<Result> => {
		if (!win || win.isDestroyed() || isWebWindow(win.webContents.id)) return null;
		const parsed = request.safeParse(payload);
		if (!parsed.success) return null;
		const { botId, sessionPath } = parsed.data;
		if (sessionPath !== null) return open(win, botId, sessionPath);
		const existing = creating.get(botId);
		if (existing) {
			const result = await existing;
			if (!result?.tabId) return result;
			const sidecar = pool.sidecarOf(result.tabId);
			return (await sidecar?.currentBotChatId?.()) === botId && pool.sidecarOf(result.tabId) === sidecar
				? show(win, result.tabId, result.cwd)
				: occupied;
		}
		const launch = open(win, botId, null);
		creating.set(botId, launch);
		try {
			return await launch;
		} finally {
			creating.delete(botId);
		}
	};
}
