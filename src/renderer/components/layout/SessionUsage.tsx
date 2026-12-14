import { BarChart3, Info } from "lucide-react";
import { Suspense, useEffect, useRef, useState } from "react";
import type { SessionStats } from "../../../shared/rpc-types";
import { useBotsAvailable } from "../../lib/bots-source";
import { lazyChunk } from "../../lib/chunk-load";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useMinuteTick } from "../../lib/now-tick";
import { useTabRpc } from "../../lib/tab-rpc";
import { botOfSession, useBotsStore } from "../../stores/bots";
import { useMessagesStore } from "../../stores/messages";
import { sessionPathOptionsForDevice } from "../../stores/remote";
import { type SessionStore, useSessionStore } from "../../stores/session";
import { sessionRuntimeStore, useRuntimeTabId } from "../../stores/session-runtime-context";
import { useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";
import { Button, Popover, Skeleton, StatusDot } from "../common";
import { useSessionStatus } from "./SessionStatus";
import { usagePair } from "./session-metrics";

const SessionUsageFigures = lazyChunk(() => import("./SessionUsageFigures"));

const STATUS_DOTS = {
	ready: "success",
	busy: "working",
	pending: "neutral",
	attention: "attention",
	offline: "warning",
	error: "danger",
} as const;

function BotStatus() {
	const { tone, label } = useSessionStatus();
	return <StatusDot className="text-sc-sm text-(--sc-text-secondary)" tone={STATUS_DOTS[tone]} label={label} />;
}

interface UsageChat {
	tabId: string;
	workerPulse: string;
}

/** A dedicated bot tab or a registered Home or side chat on its host. A worker can share its folder. */
export function useBotUsageChat(): UsageChat | null {
	const enabled = useBotsAvailable();
	const tabId = useRuntimeTabId();
	const tab = useTabsStore(s => s.tabs.find(entry => entry.id === (tabId ?? s.activeTabId)));
	const bot = useBotsStore(s => {
		if (!enabled || !tab) return;
		if (tab.botChatId) return s.state.bots.find(bot => bot.id === tab.botChatId && bot.device === tab.device);
		return botOfSession(
			s.state.bots,
			tab.sessionPath ?? tab.pendingSessionPath,
			tab.device,
			sessionPathOptionsForDevice(tab.device),
		);
	});
	if (!enabled || !tab || !(tab.botChatId || bot)) return null;
	const count = bot?.workers?.length ?? bot?.workerLinks?.length ?? 0;
	const running = bot?.workers?.filter(worker => worker.state === "working").length ?? 0;
	return { tabId: tab.id, workerPulse: `${count}:${running}` };
}

/** One reader: the desktop footer or the paired page's session bar. */
export function SessionUsage({ chat, inFooter = false }: { chat: UsageChat; inFooter?: boolean }) {
	const tabRpc = useTabRpc();
	const t = useT();
	const { tabId, workerPulse } = chat;
	const sessionId = useSessionStore(s => s.sessionId);
	const status = useSessionStore(s => s.status);
	const isStreaming = useSessionStore(s => s.isStreaming);
	const isCompacting = useSessionStore(s => s.isCompacting);
	const statsPulse = useSessionStore(s => s.statsPulse);
	const statsMessageCount = useMessagesStore(s => s.messages.length);
	const [statusOpen, setStatusOpen] = useState(false);
	const [stats, setStats] = useState<SessionStats | null>(null);
	const statusAnchorRef = useRef<HTMLButtonElement>(null);
	// Workers can accrue usage without appending to this chat. The visible window's
	// shared clock also catches midnight in the host's time zone.
	const minute = useMinuteTick(status === "ready");
	const [opened, setOpened] = useState(0);
	const statsTrigger = isStreaming ? `streaming:${statsPulse}` : `idle:${statsMessageCount}:${statsPulse}`;
	const prevSessionRef = useRef<string | null>(null);

	// biome-ignore lint/correctness/useExhaustiveDependencies: a settled append, snapshot, worker transition, opening or minute can change daily usage.
	useEffect(() => {
		if (!sessionId || status !== "ready") {
			setStats(null);
			prevSessionRef.current = null;
			return;
		}
		// Cross-session staleness is the bug: session A's tokens/cost must never
		// display over session B. Within ONE session, keeping the previous read
		// while the refetch is in flight beats a clear-refetch flicker on every
		// message append; the session-id guard rejects mismatched responses.
		if (prevSessionRef.current !== sessionId) setStats(null);
		prevSessionRef.current = sessionId;
		// Compaction rewrites the journal, so a reading taken mid-shake is noise.
		if (isCompacting) return;
		let cancelled = false;
		const requestedSessionId = sessionId;
		const originSession = sessionRuntimeStore<SessionStore>(tabId, "session") ?? useSessionStore;
		void tabRpc
			.getSessionStats()
			.then(response => {
				if (!cancelled && response.success && originSession.getState().sessionId === requestedSessionId) {
					setStats(response.data as SessionStats);
				}
			})
			.catch(() => {});
		return () => {
			cancelled = true;
		};
	}, [sessionId, statsTrigger, status, tabRpc.getSessionStats, tabId, isCompacting, workerPulse, minute, opened]);

	const days = stats?.sessionId === sessionId ? stats.botUsage : undefined;
	const pair = days && usagePair(days.today, days.yesterday);
	return (
		<>
			<Button
				aria-expanded={statusOpen}
				aria-haspopup="dialog"
				aria-label={
					pair
						? t(pair.priced ? "sessionStatus.trigger" : "sessionStatus.triggerTokens", {
								today: pair.today,
								yesterday: pair.yesterday,
							})
						: t("sessionStatus.title")
				}
				className={cx(
					"omp-session-status-trigger gap-1.5 px-2 font-normal text-(--sc-text-muted) tabular-nums hover:text-(--sc-text)",
					inFooter && "h-5! px-1.5 text-sc-xs",
				)}
				data-status-session={inFooter || undefined}
				icon={<Info />}
				onClick={() => {
					if (!statusOpen) setOpened(count => count + 1);
					setStatusOpen(!statusOpen);
				}}
				ref={statusAnchorRef}
				size="sm"
				variant="ghost"
			>
				{pair && (
					<span className="omp-session-status-cost whitespace-nowrap">
						{pair.today} <span className="text-(--sc-text-muted)">({pair.yesterday})</span>
					</span>
				)}
			</Button>
			<Popover
				anchorRef={statusAnchorRef}
				ariaLabel={t("sessionStatus.title")}
				className="w-72 max-w-[calc(100vw-1rem)] bg-(--sc-surface-popover) p-2.5 backdrop-blur-none"
				onClose={() => setStatusOpen(false)}
				open={statusOpen}
				placement={inFooter ? "top-start" : "bottom-end"}
			>
				<div className="flex items-center justify-between gap-2 pb-1.5">
					<span className="text-sc-md font-semibold text-(--sc-text)">{t("sessionStatus.title")}</span>
					<BotStatus />
				</div>
				{days ? (
					<Suspense fallback={<Skeleton className="h-32 w-full" />}>
						<SessionUsageFigures {...days} />
					</Suspense>
				) : (
					<p className="border-y border-(--sc-line) py-3 text-sc-sm text-(--sc-text-muted)">
						{t("sessionStatus.unavailable")}
					</p>
				)}
				<Button
					className="mt-1.5 w-full justify-start"
					icon={<BarChart3 />}
					onClick={() => {
						setStatusOpen(false);
						useUiStore.getState().openInsights("stats", "session");
					}}
					size="sm"
					variant="ghost"
				>
					{t("sessionStatus.openInsights")}
				</Button>
			</Popover>
		</>
	);
}
