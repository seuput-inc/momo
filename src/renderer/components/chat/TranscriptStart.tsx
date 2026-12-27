import { BookOpen, Bug, Code2, Languages, Lightbulb, PenLine, SearchCode, Sparkles } from "lucide-react";
import { useEffect } from "react";
import type { SidecarStatus } from "../../../shared/rpc-types";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { chromePlatform } from "../../lib/window-chrome";
import { useFirstRunStore } from "../../stores/first-run";
import { useMessagesStore } from "../../stores/messages";
import { useSessionStore } from "../../stores/session";
import { useRuntimeTabId } from "../../stores/session-runtime-context";
import { useActiveTabKind, useTabsStore } from "../../stores/tabs";
import { webRuntime } from "../../web/runtime";
import { Button, Card, Skeleton } from "../common";
import { FirstRunSetupSlot, useFirstRunActive } from "../onboarding/FirstRunSlot";
import { preloadTranscript } from "./transcript-chunks";

/** A tab opening an existing session file has history coming. Its empty start isn't a new chat. */
function useKnownSession(tabId: string | null) {
	return useTabsStore(state => {
		const tab = state.tabs.find(entry => entry.id === tabId);
		return Boolean(tab?.sessionPath ?? tab?.pendingSessionPath);
	});
}

export function useEmptyTranscriptProbe(tabId: string | null, empty: boolean) {
	const shownEmpty = useKnownSession(tabId) && empty;
	useEffect(() => {
		if (!shownEmpty || !tabId) return;
		// A diagnostic line only: a chunk that fails to load loses the line, never the pane.
		import("../../hooks/empty-transcript-probe").then(
			probe => probe.reportEmptyTranscript(tabId),
			() => {},
		);
	}, [shownEmpty, tabId]);
}

/** Statuses whose session reads its transcript by itself. One that ended or waits for the person has its own banner. */
const HISTORY_COMES: ReadonlySet<SidecarStatus> = new Set(["ready", "asleep", "restarting"]);

export function TranscriptStart({ homeName }: { homeName?: string }) {
	const t = useT();
	const tabId = useRuntimeTabId();
	const isStreaming = useSessionStore(s => s.isStreaming);
	const status = useSessionStore(s => s.status);
	const switchPending = useSessionStore(s => s.switchPending);
	const pageError = useMessagesStore(s => s.pageError);
	const knownSession = useKnownSession(tabId);
	// Nor does it look like one while its transcript is still being read (#996). A new session has a file too as soon as
	// its omp is up; nobody wrote to it, so its start screen waits for nothing.
	const historyRead = useMessagesStore(s => s.historyRead);
	const historyPending =
		useTabsStore(state => {
			const tab = state.tabs.find(entry => entry.id === tabId);
			return Boolean(tab?.pendingSessionPath || (tab?.sessionPath && !tab.unstarted && !tab.placeholder));
		}) && !historyRead;
	// An opened session file with no snapshot is about to deliver a page. Fetch the view alongside that read.
	useEffect(() => {
		if (historyPending) preloadTranscript();
	}, [historyPending]);
	const STARTERS = [
		{ icon: Code2, title: t("chat.starter.understand.title"), prompt: t("chat.starter.understand.prompt") },
		{ icon: Bug, title: t("chat.starter.fix.title"), prompt: t("chat.starter.fix.prompt") },
		{ icon: Sparkles, title: t("chat.starter.build.title"), prompt: t("chat.starter.build.prompt") },
		{ icon: SearchCode, title: t("chat.starter.review.title"), prompt: t("chat.starter.review.prompt") },
	] as const;
	const CHAT_STARTERS = [
		{ icon: BookOpen, title: t("chat.starter.explain.title"), prompt: t("chat.starter.explain.prompt") },
		{ icon: PenLine, title: t("chat.starter.draft.title"), prompt: t("chat.starter.draft.prompt") },
		{ icon: Lightbulb, title: t("chat.starter.brainstorm.title"), prompt: t("chat.starter.brainstorm.prompt") },
		{ icon: Languages, title: t("chat.starter.translate.title"), prompt: t("chat.starter.translate.prompt") },
	] as const;
	/** Chat tabs get a conversation-oriented empty state (agent starters assume a project). */
	const isChat = useActiveTabKind() === "chat";
	const starters = isChat ? CHAT_STARTERS : STARTERS;
	// Provider setup is window-wide. It belongs to ordinary empty sessions, including when the
	// person switches to a bot on a different host with its own accounts.
	const firstRunActive = useFirstRunActive() && !homeName;
	const firstRunOpen = useFirstRunStore(state => state.phase) !== "idle" && !homeName;

	return (
		<>
			{(status === "starting"
				? knownSession
				: historyPending && !pageError && !firstRunActive && !isStreaming && HISTORY_COMES.has(status)) &&
				!firstRunOpen &&
				!switchPending && <TranscriptSkeleton />}
			{/* An open first-run step stays up while omp starts (right after machine setup installed it): its
				    providers fill in when the session is ready. */}
			{(status !== "starting" || firstRunOpen) && !isStreaming && !switchPending && firstRunActive && (
				<FirstRunSetupSlot />
			)}
			{(status !== "starting" || (!knownSession && !firstRunOpen)) &&
				!isStreaming &&
				!switchPending &&
				!(pageError && knownSession) &&
				!historyPending &&
				!firstRunActive && (
					// `safe`: taller than a short pane, plain centring spilled
					// the top over the scroller's edge, out of reach, and left a sliver of the logo under the strip.
					<div className="omp-empty-canvas flex min-h-full flex-col justify-center-safe py-6">
						<div className="omp-empty-head flex flex-col items-center gap-3 text-center">
							<h1 className="text-sc-md font-medium text-(--sc-text)">
								{homeName
									? t("bots.chats.homeOf", { name: homeName })
									: t(isChat ? "chat.empty.title.chat" : "chat.empty.title")}
							</h1>
						</div>
						{/* Cards in a row stretch to one height, and their content centres in it: pinned to the top, a
							    one-line card beside a two-line one (English) kept ~25 px of empty bottom. */}
						{!homeName && (
							<div className="omp-starter-grid mt-6 grid grid-cols-2 gap-2.5 max-sm:grid-cols-1">
								{starters.map(({ icon: Icon, title, prompt }) => (
									<Card
										as="button"
										key={title}
										onClick={() =>
											window.dispatchEvent(
												new CustomEvent("omp:fill-composer", { detail: { text: prompt, tabId } }),
											)
										}
										className="omp-starter-card group"
										padding="md"
										radius="lg"
									>
										<span className="omp-starter-icon">
											<Icon aria-hidden className="size-(--sc-icon-sm)" />
										</span>
										<span className="min-w-0">
											<span className="block text-sc-md font-medium text-(--sc-text)">{title}</span>
											<span className="omp-starter-description mt-0.5 line-clamp-2 text-sc-sm text-(--sc-text-muted)">
												{prompt}
											</span>
										</span>
									</Card>
								))}
							</div>
						)}
					</div>
				)}
		</>
	);
}

/**
 * What an existing session's transcript looks like before anything of it is known (a first visit to it on this
 * device): the same column, a prompt and a reply's lines per turn. Still; it is replaced by the rows in place.
 */
export function TranscriptSkeleton() {
	const t = useT();
	return (
		<div
			aria-label={t("chat.history.loading")}
			className="mx-auto flex w-full flex-col gap-8 px-(--sc-column-pad) pt-10"
			data-testid="transcript-skeleton"
			role="status"
			style={{ maxWidth: "calc(var(--sc-column-reading) + 2 * var(--sc-column-pad))" }}
		>
			{[
				[34, [92, 78, 52]],
				[48, [96, 88, 70, 38]],
				[28, [90, 64]],
			].map(([prompt, lines], turn) => (
				<div aria-hidden className="flex flex-col gap-3" key={turn}>
					<Skeleton className="ml-auto h-9 rounded-(--sc-radius-lg)" style={{ width: `${prompt}%` }} />
					<div className="flex flex-col gap-2">
						{(lines as number[]).map((width, line) => (
							<Skeleton className="h-3" key={line} style={{ width: `${width}%` }} />
						))}
					</div>
				</div>
			))}
		</div>
	);
}

/**
 * Suppress WebKit's default "Inspect Element" context menu on chat transcripts in production native macOS desktop
 * builds while keeping paired web browser Copy menus, Momo's own child context menus (`defaultPrevented`),
 * editable controls, and dev builds intact.
 */
export function shouldSuppressTranscriptContextMenu(
	event: { defaultPrevented: boolean; target: EventTarget | null },
	isProd = Boolean((import.meta as ImportMeta & { env?: { PROD?: boolean } }).env?.PROD),
	isNativeWebKit = webRuntime() === null && chromePlatform() === "darwin",
): boolean {
	if (!isProd || !isNativeWebKit || event.defaultPrevented) return false;
	const el = event.target as Element | null;
	return !el?.closest?.('input,textarea,[contenteditable="true"],[contenteditable=""]');
}

const UPDATE_PILL = "rounded-(--sc-radius-full) bg-(--sc-surface-elevated) px-2.5 py-0.5"; // surface-ok: ChatStream's existing update overlay must remain legible over the first row.

/**
 * Quiet notes over the top of the transcript, never a spinner and never in the flow (nothing moves when one comes or
 * goes): `updating` is the last known rows waiting for the live read (hidden for its first 0.7 s, so a fast read
 * shows nothing), `loading` the older page streaming in above the viewport, and the failure with Retry (an alert, so
 * a screen reader hears it).
 */
export function TranscriptHistoryStatus({
	loading,
	error,
	onRetry,
	updating = false,
}: {
	loading: boolean;
	error: string | null;
	onRetry: () => void;
	updating?: boolean;
}) {
	const t = useT();
	if (!loading && !error && !updating) return null;
	return (
		<div
			data-testid="transcript-history-status"
			role={error ? "alert" : "status"}
			className={cx(
				"pointer-events-none absolute inset-x-0 top-0 z-10 flex items-center justify-center gap-2 py-1.5 text-sc-xs text-(--sc-text-muted)",
				// An older page and an update both wait 0.7 s before they show (no-loading-screens.md): a fast one never flashes.
				!error && "omp-updating-hint",
			)}
		>
			{error ? (
				// On its own surface: it lies over the first row (the failed page's place), and bare text there read as
				// part of the message under it (the owner's Windows PC, 4 Nov 2026).
				<span className="pointer-events-auto flex items-center gap-2 rounded-(--sc-radius-full) border border-(--sc-line) bg-(--sc-surface-popover) py-1 pr-1 pl-3 shadow-(--sc-shadow-sm)">
					<span>{t("chat.history.failed")}</span>
					<Button size="sm" onClick={onRetry}>
						{t("common.retry")}
					</Button>
				</span>
			) : (
				<span className={UPDATE_PILL}>{loading ? t("chat.history.loading") : t("chat.history.updating")}</span>
			)}
		</div>
	);
}
