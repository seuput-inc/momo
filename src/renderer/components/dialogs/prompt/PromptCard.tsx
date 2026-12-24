/**
 * Docked prompt card above the composer for agent in-turn prompts: numbered
 * quick-pick digits (1–9), Escape cancel, collapse-to-strip, and focus return.
 */

import { ChevronDown, ChevronUp, type LucideIcon } from "lucide-react";
import {
	createContext,
	type KeyboardEvent as ReactKeyboardEvent,
	type ReactNode,
	type RefObject,
	useContext,
	useEffect,
	useLayoutEffect,
	useRef,
	useState,
} from "react";
import { createPortal } from "react-dom";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { isImeKeyEvent } from "../../../lib/ime";
import { motionPlay } from "../../../lib/motion";
import { useRuntimeTabId, useSessionRuntime } from "../../../stores/session-runtime-context";
import { useTabsStore } from "../../../stores/tabs";
import { CardFrame } from "../../chat/cards/CardFrame";
import { Badge, IconButton, Kbd } from "../../common";
import { ForeignPrompt, useAskDock } from "./ask-dock";

export const PromptQueueContext = createContext(0);

/** First line names the prompt; any following lines are its body. */
export function splitTitle(title: string): { label: string; body: string } {
	const [first = "", ...rest] = title.split("\n");
	return { label: first.trim(), body: rest.join("\n").trim() };
}

/** Focuses `ref` on mount only when this card's tab is the active tab. */
export function useActiveTabFocus(ref: RefObject<HTMLElement | null>): void {
	const tabId = useRuntimeTabId();
	useEffect(() => {
		if (!tabId || useTabsStore.getState().activeTabId === tabId) ref.current?.focus();
	}, [ref, tabId]);
}

function PromptDock({ children }: { children: ReactNode }) {
	const dock = useAskDock();
	if (dock) return createPortal(children, dock);
	return (
		<div className="omp-prompt-dock pointer-events-none fixed inset-x-0 bottom-3 z-(--sc-z-popover)">
			<div className="omp-composer-shell pointer-events-auto">{children}</div>
		</div>
	);
}

const isTextField = (target: EventTarget | null): boolean =>
	target instanceof HTMLElement && target.matches("input, textarea, [contenteditable='true']");

function useCardFocus(cardRef: RefObject<HTMLElement | null>, enabled: boolean): void {
	const tabId = useSessionRuntime()?.tabId;
	useEffect(() => {
		if (!enabled || (tabId && useTabsStore.getState().activeTabId !== tabId)) return;
		const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
		const card = cardRef.current;
		card?.focus();
		return () => {
			if (tabId && useTabsStore.getState().activeTabId !== tabId) return;
			const active = document.activeElement;
			if (!active || active === document.body || card?.contains(active)) opener?.focus();
		};
	}, [cardRef, enabled, tabId]);
}

export interface PromptCardProps {
	label: string;
	regionLabel?: string;
	labelId?: string;
	icon: LucideIcon;
	iconClassName?: string;
	headerAside?: ReactNode;
	digitCount?: number;
	autoFocus?: boolean;
	cancelHint?: string;
	sessionQuestion?: string;
	onCancel: () => void;
	onDigit?: (n: number) => void;
	onConfirm?: () => void;
	children: ReactNode;
	footer?: ReactNode;
}

export function PromptCard({
	label,
	regionLabel,
	labelId,
	icon: Icon,
	iconClassName,
	headerAside,
	digitCount,
	autoFocus = true,
	cancelHint,
	sessionQuestion,
	onCancel,
	onDigit,
	onConfirm,
	children,
	footer,
}: PromptCardProps) {
	const t = useT();
	const waiting = useContext(PromptQueueContext);
	const foreign = useContext(ForeignPrompt);
	const runtimeTabId = useSessionRuntime()?.tabId;
	const paneTabId = foreign?.dockTabId ?? runtimeTabId;
	const focusPane = () => {
		// A bot group's room shows a member's card in a dock that is no tab's pane.
		const { tabs, switchTab } = useTabsStore.getState();
		if (paneTabId && tabs.some(tab => tab.id === paneTabId)) void switchTab(paneTabId);
	};
	const cardRef = useRef<HTMLDivElement>(null);
	const stripRef = useRef<HTMLButtonElement>(null);
	useCardFocus(cardRef, autoFocus);
	const [collapsed, setCollapsed] = useState(false);
	const fold = (next: boolean) => {
		setCollapsed(next);
		requestAnimationFrame(() => (next ? stripRef.current : cardRef.current)?.focus());
	};
	useLayoutEffect(() => () => motionPlay()?.leaveGhost(cardRef.current), []);

	const onKeyDown = (event: ReactKeyboardEvent<HTMLElement>) => {
		if (isImeKeyEvent(event.nativeEvent)) return;
		if (onConfirm && event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
			event.preventDefault();
			event.stopPropagation();
			if (!event.repeat) onConfirm();
			return;
		}
		if (event.key === "Escape") {
			event.preventDefault();
			event.stopPropagation();
			onCancel();
			return;
		}
		if (event.key === "Tab" && !event.shiftKey && event.target === event.currentTarget) {
			const answer = event.currentTarget.querySelector<HTMLElement>("[data-prompt-default]");
			if (answer) {
				event.preventDefault();
				answer.focus();
				return;
			}
		}
		if (!onDigit || isTextField(event.target) || event.metaKey || event.ctrlKey || event.altKey) return;
		if (/^[1-9]$/.test(event.key)) {
			event.preventDefault();
			onDigit(Number(event.key));
		}
	};

	const maxDigit = digitCount ? Math.min(9, digitCount) : 0;
	const showShortcutStrip = Boolean(onDigit && maxDigit > 0);
	const iconEl = <Icon aria-hidden className={cx("size-(--sc-icon-sm) shrink-0 text-(--sc-accent)", iconClassName)} />;

	return (
		<PromptDock>
			{collapsed && (
				<div
					className="omp-prompt-strip mb-2 flex min-w-0 items-center gap-2 rounded-(--sc-radius-lg) border border-(--sc-line) bg-(--sc-surface-popover) py-1 ps-3 pe-1 shadow-(--sc-shadow-sm)"
					data-prompt-strip
				>
					{iconEl}
					<span className="min-w-0 flex-1 truncate text-sc-sm text-(--sc-text)">{label}</span>
					<IconButton
						icon={<ChevronUp />}
						label={t("prompt.expand")}
						onClick={() => fold(false)}
						ref={stripRef}
						size="sm"
					/>
				</div>
			)}
			<CardFrame
				aria-label={regionLabel ?? label}
				avatar={
					<span className="flex size-6 shrink-0 items-center justify-center rounded-(--sc-radius-md) border border-(--sc-line) bg-(--sc-surface-popover)">
						{iconEl}
					</span>
				}
				className="omp-pop-in omp-prompt-card mb-2 outline-none [--sc-pop-origin:bottom_center]"
				data-prompt-card
				data-session-question={sessionQuestion}
				footer={
					(Boolean(footer) || showShortcutStrip) && (
						<div className="flex shrink-0 flex-wrap items-center justify-between gap-x-3 gap-y-2">
							{showShortcutStrip && (
								<span
									className="flex shrink-0 items-center gap-2.5 text-sc-xs text-(--sc-text-muted) keyboard-hint"
									data-prompt-shortcuts
								>
									<span className="inline-flex items-center gap-1">
										<Kbd shortcut={maxDigit === 1 ? "1" : `1–${maxDigit}`} />
										{t("input.menu.hintPick")}
									</span>
									{onConfirm && (
										<span className="inline-flex items-center gap-1" data-prompt-confirm-hint>
											<Kbd shortcut="⌘↵" />
											{t("input.menu.hintSubmit")}
										</span>
									)}
									<span className="inline-flex items-center gap-1">
										<Kbd shortcut="Esc" />
										{cancelHint ?? t("input.menu.hintClose")}
									</span>
								</span>
							)}
							{footer}
						</div>
					)
				}
				hidden={collapsed}
				onFocusCapture={focusPane}
				onKeyDown={onKeyDown}
				onPointerDownCapture={focusPane}
				ref={cardRef}
				role="region"
				tabIndex={-1}
				title={<span id={labelId}>{label}</span>}
				trailing={
					<>
						{foreign?.from && (
							<span className="inline-flex min-w-0" data-prompt-from-child>
								<Badge className="max-w-48 truncate" variant="info">
									{t("extDialog.fromChild", { title: foreign.from })}
								</Badge>
							</span>
						)}
						{waiting > 0 && (
							<span className="inline-flex" data-prompt-waiting>
								<Badge variant="muted">{t("extDialog.waiting", { count: waiting })}</Badge>
							</span>
						)}
						{headerAside}
						<IconButton
							data-prompt-collapse
							icon={<ChevronDown />}
							label={t("prompt.collapse")}
							onClick={() => fold(true)}
							size="sm"
						/>
					</>
				}
			>
				{children}
			</CardFrame>
		</PromptDock>
	);
}

export function TimeoutFooter({ remaining }: { remaining: number | null }) {
	const t = useT();
	if (remaining === null) return null;
	return (
		<span className="text-sc-xs tabular-nums text-(--sc-text-muted)" data-prompt-countdown>
			{t("extDialog.autoDismiss", { seconds: Math.ceil(remaining / 1000) })}
		</span>
	);
}
