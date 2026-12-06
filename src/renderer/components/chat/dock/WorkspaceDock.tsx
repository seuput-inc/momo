/**
 * Workspace dock: the region between the transcript and the composer. Beside the open side panel, or under the
 * composer's work rail, what they say does not show here again (#48: the island and the todo card's peek step aside). It holds the todo list (collapsed to one
 * line), the goal strip and the island (which hides itself while a turn runs: the work card then says its agents and
 * sessions). The work card draws no todo or goal: the dock (and the work board, where it docks) is the one place the
 * todo progress and the goal live.
 * Subagents never get a card of their own: while a turn runs their lanes live in the work card and the
 * roster in the sidebar; the island row sums up agents still working or waiting and running background shells.
 * The dock still owns the stream-time roster poll, since it is mounted in every tab.
 * Each card self-gates its visibility, so the region collapses to zero height
 * on an idle session; the stack scrolls within a capped height so the composer
 * is never pushed off-screen, and gives way to a card waiting above the composer
 * (`--sc-dock-room`, ask-dock.tsx) down to nothing. Every card sits behind its own error
 * boundary: a card crash must never take down the composer.
 */

import type { KeyboardEvent as ReactKeyboardEvent, PointerEvent as ReactPointerEvent } from "react";
import { useCallback, useEffect, useRef, useState } from "react";
import { useOverlayPresence } from "../../../hooks/use-overlay-presence";
import { useShellMode } from "../../../hooks/use-shell-mode";
import { useSubagentRosterPoll } from "../../../hooks/use-subagent-roster-poll";
import { useT } from "../../../lib/i18n";
import { useSessionStore } from "../../../stores/session";
import { selectTodoCardVisible, useTodoStore } from "../../../stores/todo";
import { useUiStore } from "../../../stores/ui";
import { PanelErrorBoundary } from "../../common";
import { GoalDockBar } from "./GoalDockBar";
import { TodoDockCard } from "./TodoDockCard";
import { useWorkspaceDockFocus, WorkspaceDockFocusProvider } from "./WorkspaceDockFocus";
import { WorkspaceIsland } from "./WorkspaceIsland";

const FOCUS_MIN_HEIGHT = 200;

/** The tallest a focused card may grow: the window keeps room for the composer and the transcript's head. */
function focusMaxHeight(): number {
	return Math.max(FOCUS_MIN_HEIGHT, window.innerHeight - 220);
}

function clampFocusHeight(height: number): number {
	return Math.round(Math.min(focusMaxHeight(), Math.max(FOCUS_MIN_HEIGHT, height)));
}

/** The cap before any resize (the scroller's CSS default `min(50dvh, calc(100dvh - 300px))`), within the handle's bounds. */
function defaultFocusHeight(): number {
	return clampFocusHeight(Math.min(window.innerHeight / 2, window.innerHeight - 300));
}

function WorkspaceDockContent() {
	const { focusedCard } = useWorkspaceDockFocus();
	const t = useT();
	const goalVisible = useSessionStore(state => state.goal !== null);
	const todoVisible = useTodoStore(selectTodoCardVisible);
	// A card that ends stays for its fade-out (`fast`, the exit class's own duration), then the stack closes up.
	const todo = useOverlayPresence(todoVisible, "fast");
	const cardsVisible = todo.mounted;
	// One fact, one place (#48): beside the open side panel (whose Work view lists the todos) the todo card's one-line
	// peek steps aside (`data-panel-holds`, components.css); a card the person opened to edit stays.
	const panelShown = useUiStore(state => state.panelVisible);
	const phone = useShellMode() === "phone";

	// Focused-card height: user-resizable via the drag handle above the stack,
	// persisted across launches. null = fall back to the viewport-derived cap.
	const scrollerRef = useRef<HTMLDivElement>(null);
	const dragRef = useRef<{ startY: number; startH: number } | null>(null);
	const [focusHeight, setFocusHeight] = useState<number | null>(() => {
		try {
			const stored = Number(localStorage.getItem("omp.dock.focusHeight"));
			return stored >= FOCUS_MIN_HEIGHT ? clampFocusHeight(stored) : null;
		} catch {
			return null;
		}
	});
	const clampHeight = useCallback(clampFocusHeight, []);
	const persistHeight = useCallback((height: number) => {
		try {
			localStorage.setItem("omp.dock.focusHeight", String(height));
		} catch {
			/* storage unavailable — session-only */
		}
	}, []);
	useEffect(() => {
		const clamp = () => setFocusHeight(height => (height === null ? null : clampFocusHeight(height)));
		window.addEventListener("resize", clamp);
		return () => window.removeEventListener("resize", clamp);
	}, []);

	const onHandleDown = (event: ReactPointerEvent<HTMLDivElement>) => {
		const el = scrollerRef.current;
		if (!el) return;
		dragRef.current = { startY: event.clientY, startH: el.clientHeight };
		event.currentTarget.setPointerCapture(event.pointerId);
	};
	const onHandleMove = (event: ReactPointerEvent<HTMLDivElement>) => {
		const drag = dragRef.current;
		if (!drag) return;
		setFocusHeight(clampHeight(drag.startH + (drag.startY - event.clientY)));
	};
	const onHandleUp = (event: ReactPointerEvent<HTMLDivElement>) => {
		if (!dragRef.current) return;
		dragRef.current = null;
		event.currentTarget.releasePointerCapture(event.pointerId);
		if (focusHeight != null) persistHeight(focusHeight);
	};
	const onHandleKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
		if (!focusedCard) return;
		// The handle sets the card's cap, never its content's height: a short list stays short under any cap.
		const current = focusHeight ?? defaultFocusHeight();
		const next =
			event.key === "Home"
				? FOCUS_MIN_HEIGHT
				: event.key === "End"
					? focusMaxHeight()
					: event.key === "ArrowUp"
						? clampHeight(current + 48)
						: event.key === "ArrowDown"
							? clampHeight(current - 48)
							: null;
		if (next === null) return;
		event.preventDefault();
		setFocusHeight(next);
		persistHeight(next);
	};

	// Summary state stays compact; a focused card renders the full list under the handle's height.
	const cap = focusedCard
		? focusHeight === null
			? "min(50dvh, calc(100dvh - 300px))"
			: `${focusHeight}px`
		: "min(40vh, 320px)";

	return (
		<div
			className="flex flex-col gap-2 pb-2 empty:hidden"
			data-focused-card={focusedCard ?? undefined}
			data-panel-holds={(panelShown && !phone) || undefined}
			data-workspace-dock
		>
			<PanelErrorBoundary>
				<WorkspaceIsland />
			</PanelErrorBoundary>
			{cardsVisible && (
				<>
					{focusedCard && (
						<div
							aria-label={t("dock.resizeHeight")}
							aria-orientation="horizontal"
							aria-valuemax={focusMaxHeight()}
							aria-valuemin={FOCUS_MIN_HEIGHT}
							aria-valuenow={focusHeight ?? defaultFocusHeight()}
							className="mx-auto h-1.5 w-16 cursor-row-resize touch-none rounded-(--sc-radius-full) bg-(--sc-line-strong) hover:bg-(--sc-line-strong) focus-visible:outline-2 focus-visible:outline-(--sc-accent)"
							data-testid="workspace-dock-resize"
							onKeyDown={onHandleKeyDown}
							onPointerDown={onHandleDown}
							onPointerMove={onHandleMove}
							onPointerUp={onHandleUp}
							role="separator"
							tabIndex={0}
							title={t("dock.resizeHeight")}
						/>
					)}
					<div
						// No stable scrollbar gutter: it would inset the cards from
						// the composer's edges. Overlay scrollbars need none.
						className="flex flex-col gap-2 overflow-y-auto overscroll-contain"
						data-testid="workspace-dock"
						ref={scrollerRef}
						// The cap is inline: an arbitrary-value class cannot hold `calc(100dvh - 300px)` (the bare dash
						// drops the declaration). While a card waits above the composer, the cards yield to it and to the
						// transcript floor (`--sc-dock-room`, ask-dock.tsx).
						style={{
							maxHeight: `min(${cap}, var(--sc-dock-room, 100dvh))`,
						}}
					>
						{todo.mounted && (
							<PanelErrorBoundary>
								<TodoDockCard exiting={todo.closing} />
							</PanelErrorBoundary>
						)}
					</div>
				</>
			)}
			{goalVisible && (
				<PanelErrorBoundary>
					<GoalDockBar />
				</PanelErrorBoundary>
			)}
		</div>
	);
}

export function WorkspaceDock() {
	useSubagentRosterPoll();
	return (
		<WorkspaceDockFocusProvider>
			<WorkspaceDockContent />
		</WorkspaceDockFocusProvider>
	);
}
