import {
	type CSSProperties,
	type FocusEvent,
	type ReactElement,
	useCallback,
	useEffect,
	useRef,
	useState,
} from "react";
import { createPortal } from "react-dom";
import type { RpcContextReportResult } from "../../../../shared/rpc-types";
import { useOverlayPresence } from "../../../hooks/use-overlay-presence";
import { useCompactionPoints } from "../../../lib/compaction-limits";
import { type ContextTone, contextTone, contextUsageView, formatWindow } from "../../../lib/context-usage";
import { cx, formatTokens } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useTabRpc } from "../../../lib/tab-rpc";
import { useModelStore } from "../../../stores/model";
import { useSessionStore } from "../../../stores/session";
import { useViewChunk, viewChunk } from "../../chat/view-chunk";
import { Skeleton, Tooltip } from "../../common";
import { popoverTabStops, tabOutOfPopover } from "../../common/popover-focus";
import { ComposerSheet } from "./ComposerSheet";
import { keepFocus } from "./keep-focus";

interface AnchorPosition {
	bottom?: number;
	left: number;
	top?: number;
	width: number;
}

const details = viewChunk(() => import("./ContextUsageDetails"));

function preloadDetails() {
	void details.preload().catch(() => {});
}

const POPOVER_WIDTH = 336;
/** Long enough that a pointer crossing the ring toward the mic does not flash the breakdown (Orca's ring). */
const HOVER_OPEN_DELAY_MS = 150;
/** Long enough for the pointer to cross the gap between the ring and the breakdown. */
const HOVER_CLOSE_DELAY_MS = 100;
const POPOVER_ESTIMATED_HEIGHT = 220;
const VIEWPORT_EDGE = 12;

/**
 * Compact context control beside Send, the same on every shell: a ring that fills with the used share of the window
 * and turns warning near the compaction point and danger at it (`contextTone`). Its numbers ("Context 62% · 124k /
 * 200k · compacts at 160k") are the accessible name and the tooltip, never text on the toolbar. A hover or a click or
 * Enter/Space reveals the native provider-anchored token breakdown without opening the full context-report modal
 * (the tooltip stays off while it shows: the breakdown says the same). Keyboard focus alone never opens it; an
 * Enter/Space open moves focus into the breakdown, Tab past its last control closes it and goes on to the next toolbar
 * control, Escape closes it and returns to the ring.
 */
export function ContextUsagePopover({ variant = "ring" }: { variant?: "ring" | "sheet" }) {
	/** The phone: the breakdown is a bottom sheet (no floating card, no hover) and the ring keeps the field's focus. */
	const sheet = variant === "sheet";
	const t = useT();
	const rpc = useTabRpc();
	const contextUsage = useSessionStore(state => state.contextUsage);
	const sessionId = useSessionStore(state => state.sessionId);
	const sidecarReady = useSessionStore(state => state.status) === "ready";
	const model = useModelStore(state => state.model);
	const nativeBackend = useModelStore(state => state.nativeBackend);
	const modelSelector = model ? `${model.provider}/${model.id}` : null;
	const points = useCompactionPoints(sidecarReady && !nativeBackend, modelSelector);
	/** Where the tab compacts by itself, in tokens, as its backend resolves it; absent while it does not or does not say. */
	const compactAt = nativeBackend
		? contextUsage?.compactAt
		: modelSelector
			? points?.bySelector.get(modelSelector)?.tokens
			: undefined;
	const [open, setOpen] = useState(false);
	const ContextUsageDetails = useViewChunk(details, open)?.default;
	const [pinned, setPinned] = useState(false);
	const [anchor, setAnchor] = useState<AnchorPosition | null>(null);
	const [report, setReport] = useState<RpcContextReportResult | null>(null);
	const [loadedKey, setLoadedKey] = useState("");
	const [loading, setLoading] = useState(false);
	const [error, setError] = useState(false);
	const buttonRef = useRef<HTMLButtonElement>(null);
	const popoverRef = useRef<HTMLDivElement>(null);
	const closeTimer = useRef<number | undefined>(undefined);
	// The popover leaves in `instant` (`omp-pop-out`); the phone's sheet has its own presence (ComposerSheet).
	const { mounted, closing } = useOverlayPresence(open, "instant");
	/** Opened with Enter or Space: focus moves into the breakdown once it is on screen (never on a hover or a focus). */
	const focusPanel = useRef(false);

	const focusBreakdown = useCallback(() => {
		const panel = popoverRef.current;
		if (!panel || !focusPanel.current) return;
		const first = popoverTabStops(panel)[0];
		if (first) {
			focusPanel.current = false;
			first.focus();
		}
	}, []);
	useEffect(() => {
		if (pinned && mounted) focusBreakdown();
	}, [focusBreakdown, pinned, mounted]);

	const usageKey = JSON.stringify([
		sessionId,
		modelSelector,
		contextUsage?.tokens,
		contextUsage?.contextWindow,
		contextUsage?.anchored,
	]);

	const updateAnchor = useCallback(() => {
		const rect = buttonRef.current?.getBoundingClientRect();
		if (!rect) return;
		const viewportWidth = Number.isFinite(window.innerWidth) && window.innerWidth > 0 ? window.innerWidth : 1024;
		const viewportHeight = Number.isFinite(window.innerHeight) && window.innerHeight > 0 ? window.innerHeight : 768;
		const width = Math.min(POPOVER_WIDTH, viewportWidth - VIEWPORT_EDGE * 2);
		const left = Math.max(VIEWPORT_EDGE, Math.min(rect.right - width, viewportWidth - width - VIEWPORT_EDGE));
		if (rect.top >= POPOVER_ESTIMATED_HEIGHT + VIEWPORT_EDGE) {
			setAnchor({ bottom: viewportHeight - rect.top + 10, left, width });
			return;
		}
		setAnchor({ left, top: rect.bottom + 10, width });
	}, []);

	const cancelScheduledClose = useCallback(() => {
		if (closeTimer.current !== undefined) {
			window.clearTimeout(closeTimer.current);
			closeTimer.current = undefined;
		}
	}, []);

	const reveal = useCallback(() => {
		cancelScheduledClose();
		updateAnchor();
		setOpen(true);
	}, [cancelScheduledClose, updateAnchor]);

	const dismiss = useCallback(() => {
		cancelScheduledClose();
		setOpen(false);
		setPinned(false);
		focusPanel.current = false;
		// Escape from inside the breakdown: the portaled panel is about to go, focus goes back to the ring.
		if (popoverRef.current?.contains(document.activeElement)) buttonRef.current?.focus();
	}, [cancelScheduledClose]);

	const scheduleClose = useCallback(() => {
		if (pinned) return;
		cancelScheduledClose();
		closeTimer.current = window.setTimeout(() => setOpen(false), HOVER_CLOSE_DELAY_MS);
	}, [cancelScheduledClose, pinned]);

	/** A hover's open waiting out its delay, and the Escape listener that can still drop it (Orca's context ring). */
	const pendingOpen = useRef<(() => void) | null>(null);
	const cancelPendingOpen = useCallback(() => {
		pendingOpen.current?.();
		pendingOpen.current = null;
	}, []);
	const revealAfterHover = useCallback(() => {
		preloadDetails();
		cancelPendingOpen();
		cancelScheduledClose();
		// The breakdown is not on screen yet, so its own Escape cannot cancel the open: a key listener does.
		const onKeyDown = (event: KeyboardEvent) => {
			if (event.key === "Escape") cancelPendingOpen();
		};
		const timer = window.setTimeout(() => {
			pendingOpen.current = null;
			document.removeEventListener("keydown", onKeyDown, true);
			reveal();
		}, HOVER_OPEN_DELAY_MS);
		document.addEventListener("keydown", onKeyDown, true);
		pendingOpen.current = () => {
			window.clearTimeout(timer);
			document.removeEventListener("keydown", onKeyDown, true);
		};
	}, [cancelPendingOpen, cancelScheduledClose, reveal]);

	useEffect(
		() => () => {
			cancelScheduledClose();
			cancelPendingOpen();
		},
		[cancelScheduledClose, cancelPendingOpen],
	);

	/** Focus moving on to a control outside the ring and the breakdown closes it, pinned or not (Tab out of it). */
	const closeOnFocusOut = (event: FocusEvent<HTMLElement>) => {
		const next = event.relatedTarget as Node | null;
		if (buttonRef.current?.contains(next) || popoverRef.current?.contains(next)) return;
		if (next) dismiss();
		else scheduleClose();
	};

	useEffect(() => {
		if (!open || sheet) return;
		const onViewportChange = () => updateAnchor();
		const onPointerDown = (event: PointerEvent) => {
			const target = event.target as Node | null;
			if (buttonRef.current?.contains(target) || popoverRef.current?.contains(target)) return;
			dismiss();
		};
		const onKeyDown = (event: globalThis.KeyboardEvent) => {
			if (event.key !== "Escape") return;
			// Claim the keypress: the app-wide Escape handler runs next on window and
			// would abort the active turn in the same keystroke that closed this popover.
			event.preventDefault();
			dismiss();
		};
		window.addEventListener("resize", onViewportChange);
		window.addEventListener("scroll", onViewportChange, true);
		document.addEventListener("pointerdown", onPointerDown);
		document.addEventListener("keydown", onKeyDown);
		return () => {
			window.removeEventListener("resize", onViewportChange);
			window.removeEventListener("scroll", onViewportChange, true);
			document.removeEventListener("pointerdown", onPointerDown);
			document.removeEventListener("keydown", onKeyDown);
		};
	}, [sheet, dismiss, open, updateAnchor]);

	const [attempt, setAttempt] = useState(0);

	/* The retry button's bump is the only reason this effect re-runs; nothing
	   inside reads it. */
	// biome-ignore lint/correctness/useExhaustiveDependencies: retry re-reads by bump
	useEffect(() => {
		if (!open || !sidecarReady || usageKey === loadedKey) return;
		let cancelled = false;
		setLoading(true);
		setError(false);
		void rpc
			.getContextReport()
			.then(response => {
				if (cancelled) return;
				if (response.success) {
					setReport(response.data as RpcContextReportResult);
					setLoadedKey(usageKey);
				} else {
					setError(true);
				}
			})
			.catch(() => {
				if (!cancelled) setError(true);
			})
			.finally(() => {
				if (!cancelled) setLoading(false);
			});
		return () => {
			cancelled = true;
		};
	}, [attempt, loadedKey, open, sidecarReady, usageKey, rpc]);

	// A measured state can arrive while a host is still serving its transcript estimate.
	// Keep the headline and the category bars on the same reading.
	const loaded = loadedKey === usageKey ? report : null;
	const currentReport = contextUsage?.anchored && loaded?.breakdown?.anchored === false ? null : loaded;
	const breakdown = currentReport?.breakdown;
	const view = contextUsageView(contextUsage, breakdown);
	const { capacityKnown, contextWindow, percent, usedTokens } = view;

	const hasReading = Boolean(contextUsage || breakdown);

	const tone = contextTone(view, compactAt);
	const used = formatTokens(usedTokens);
	const capacity = formatWindow(contextWindow);
	const percentRounded = Math.round(percent);
	const label = !hasReading
		? t("contextUsage.noReading")
		: !capacityKnown
			? t("contextUsage.ringUnknown", { used })
			: compactAt
				? t("contextUsage.ringCompacts", {
						percent: percentRounded,
						used,
						window: capacity,
						point: formatTokens(compactAt),
					})
				: t("contextUsage.ring", { percent: percentRounded, used, window: capacity });

	const popoverStyle: CSSProperties | undefined = anchor
		? ({
				bottom: anchor.bottom,
				left: anchor.left,
				top: anchor.top,
				width: anchor.width,
				maxHeight: `calc(100dvh - ${(anchor.bottom ?? anchor.top ?? 0) + VIEWPORT_EDGE}px)`,
				// Grows from the ring: out of the edge that faces it.
				"--sc-pop-origin": anchor.bottom === undefined ? "top center" : "bottom center",
			} as CSSProperties)
		: undefined;

	const frame = (panel: ReactElement) =>
		sheet ? (
			<ComposerSheet label={t("contextUsage.title")} onClose={dismiss} open={open}>
				{panel}
			</ComposerSheet>
		) : (
			createPortal(panel, document.body)
		);

	return (
		<div
			className="relative shrink-0"
			onMouseEnter={sheet ? undefined : revealAfterHover}
			onMouseLeave={
				sheet
					? undefined
					: () => {
							cancelPendingOpen();
							scheduleClose();
						}
			}
		>
			<Tooltip content={label} describe={false} hidden={open}>
				{/* controls-ok: the popover's trigger is the context ring itself; IconButton would redraw the ring at icon size */}
				<button
					aria-controls={mounted ? "omp-context-usage-popover" : undefined}
					aria-expanded={open}
					aria-haspopup="dialog"
					aria-label={label}
					className={cx(
						"omp-context-usage-trigger inline-flex h-(--sc-control-sm) min-w-0 items-center justify-center rounded-(--sc-radius-sm) px-1.5 transition-colors duration-(--sc-duration-instant)",
						open
							? "bg-(--sc-selected) text-(--sc-text)"
							: "text-(--sc-text-muted) hover:bg-(--sc-hover) hover:text-(--sc-text)",
					)}
					data-context-ring={tone}
					onFocus={preloadDetails}
					onTouchStart={preloadDetails}
					onBlur={sheet ? undefined : closeOnFocusOut}
					// A readout: a press keeps the focus where it was, in the composer (Orca's ring), on every shell.
					onMouseDown={keepFocus.onMouseDown}
					onClick={event => {
						cancelPendingOpen();
						if (sheet) {
							if (open) dismiss();
							else reveal();
							return;
						}
						if (open && pinned) {
							dismiss();
							return;
						}
						reveal();
						setPinned(true);
						// Enter or Space (a click without a pointer): the keyboard user's focus goes into the breakdown.
						if (event.detail === 0) focusPanel.current = true;
					}}
					ref={buttonRef}
					type="button"
				>
					<ContextRing percent={capacityKnown ? percent : null} tone={tone} />
				</button>
			</Tooltip>

			{(sheet || (mounted && anchor)) &&
				frame(
					<div
						aria-hidden={closing || undefined}
						aria-label={sheet ? undefined : t("contextUsage.title")}
						className={cx(
							sheet
								? "px-3 pt-1 pb-1 break-keep text-(--sc-text)"
								: "fixed z-(--sc-z-popover) overflow-y-auto rounded-(--sc-radius-xl) border border-(--sc-line) bg-(--sc-surface-popover) break-keep text-(--sc-text) shadow-(--sc-shadow-md)",
							!sheet && (closing ? "omp-pop-out pointer-events-none" : "omp-pop-in"),
						)}
						id="omp-context-usage-popover"
						inert={closing}
						onBlur={sheet ? undefined : closeOnFocusOut}
						onFocus={sheet ? undefined : cancelScheduledClose}
						onKeyDown={event => {
							const panel = popoverRef.current;
							if (panel && tabOutOfPopover(event, panel, buttonRef.current)) dismiss();
						}}
						onMouseEnter={sheet ? undefined : cancelScheduledClose}
						onMouseLeave={sheet ? undefined : scheduleClose}
						ref={popoverRef}
						role={sheet ? undefined : pinned ? "dialog" : "group"}
						style={sheet ? undefined : popoverStyle}
					>
						{ContextUsageDetails ? (
							<ContextUsageDetails
								sheet={sheet}
								view={view}
								hasReading={hasReading}
								ring={capacityKnown && <ContextRing detail percent={percent} tone={tone} />}
								compactAt={compactAt}
								report={currentReport ?? undefined}
								measured={breakdown?.anchored ?? contextUsage?.anchored ?? false}
								loading={loading}
								error={error}
								dismiss={dismiss}
								onRetry={() => setAttempt(count => count + 1)}
								onReady={focusBreakdown}
							/>
						) : (
							<Skeleton className="m-3 h-36" />
						)}
					</div>,
				)}
		</div>
	);
}

const RING_TONE: Record<ContextTone, string> = {
	// Orca's ring takes the control's own text colour until a warning: muted at rest, lifting on hover.
	unknown: "",
	ok: "",
	warning: "text-(--sc-warning)",
	danger: "text-(--sc-danger)",
};

/**
 * The composer's context meter glyph: a crisp 16px Orca ring whose arc is the used share of the window,
 * coloured by `tone`. No known capacity draws the empty track only — a share would be invented. The arc
 * and colour ease to a new value once (`.omp-context-ring` in components.css); nothing loops, and reduced
 * motion or software compositing jumps.
 */
function ContextRing({ percent, tone, detail }: { percent: number | null; tone: ContextTone; detail?: boolean }) {
	const radius = detail ? 7.375 : 7;
	const circumference = 2 * Math.PI * radius;
	const filled = percent === null ? 0 : (Math.min(100, Math.max(0, percent)) / 100) * circumference;
	return (
		<svg
			aria-hidden
			className={cx(
				"omp-context-ring shrink-0 -rotate-90",
				detail ? "absolute inset-0 size-full" : "size-(--sc-icon-md)",
				detail && tone === "ok" ? "text-(--sc-accent)" : RING_TONE[tone],
			)}
			viewBox="0 0 16 16"
		>
			{/* Orca's track: the arc's own colour at a quarter, so it reads as a gauge in every tone. */}
			<circle
				cx="8"
				cy="8"
				fill="none"
				r={radius}
				stroke="currentColor"
				strokeOpacity="0.25"
				strokeWidth={detail ? 1.25 : 2}
			/>
			<circle
				cx="8"
				cy="8"
				data-context-arc={percent === null ? undefined : Math.round(percent)}
				fill="none"
				r={radius}
				stroke="currentColor"
				strokeDasharray={`${filled} ${circumference}`}
				strokeLinecap={filled > 0 ? "round" : "butt"}
				strokeWidth={detail ? 1.25 : 2}
			/>
		</svg>
	);
}
