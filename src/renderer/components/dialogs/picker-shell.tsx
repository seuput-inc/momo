/**
 * Shared primitives for lazy/on-demand picker overlays and async dialogs
 * (kept out of the first-screen bundle).
 */

import { Check, RefreshCw, RotateCw, TriangleAlert, X } from "lucide-react";
import {
	type ComponentProps,
	type KeyboardEvent as ReactKeyboardEvent,
	type ReactNode,
	type RefObject,
	useCallback,
	useEffect,
	useId,
	useLayoutEffect,
	useRef,
	useState,
} from "react";
import type { RpcActiveTool, RpcResponse, RpcToolSource } from "../../../shared/rpc-types";
import { pickerSearchUsesKeyboard, useShellMode } from "../../hooks/use-shell-mode";
import { type InlineFailure, inlineFailure } from "../../lib/error-detail";
import { cx, formatTokens } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { listboxTarget } from "../../lib/listbox-nav";
import { useSessionStore } from "../../stores/session";
import { toastError } from "../../stores/toast";
import { outgrows } from "../../stores/turn-selection";
import {
	Button,
	EmptyState,
	IconButton,
	InlineNotice,
	Kbd,
	Modal,
	type ModalAnchor,
	type ModalProps,
	OptionRow,
	SearchField,
	SkeletonRows,
	Spinner,
} from "../common";
import { SpeedModeField, ThinkingLevelField, useSpeedModeOptions } from "../layout/composer/ThinkingControl";

export const DEFAULT_SKELETON_WIDTHS: readonly number[] = [60, 44, 70, 52];
const TOOL_SOURCES: readonly RpcToolSource[] = ["builtin", "mcp", "extension", "plugin"];

/** Active tools matching `query`, grouped by provenance in fixed order. */
export function groupToolsBySource(tools: readonly RpcActiveTool[], query: string) {
	const q = query.trim().toLowerCase();
	return TOOL_SOURCES.map(source => ({
		source,
		tools: tools.filter(
			t =>
				t.source === source &&
				(!q || t.name.toLowerCase().includes(q) || (t.description ?? "").toLowerCase().includes(q)),
		),
	})).filter(group => group.tools.length > 0);
}

/** Shared keyboard listbox navigation, clamping, scroll-into-view, open focus, and SearchField/OptionRow prop builders. */
export function usePickerNav(o: {
	open: boolean;
	count: number;
	onSelect: (index: number) => void;
	optionAttr?: string;
	focusOnOpen?: boolean;
	ignoreHomeEnd?: boolean;
	onUnhandledKey?: (event: ReactKeyboardEvent<HTMLElement>) => boolean;
}) {
	const optionAttr = o.optionAttr ?? "data-option-index";
	const focusOnOpen = o.focusOnOpen ?? true;
	const [activeIndex, setActiveIndex] = useState(0);
	const inputRef = useRef<HTMLInputElement>(null);
	const listRef = useRef<HTMLDivElement>(null);
	const listboxId = useId();

	useEffect(() => {
		if (o.open && focusOnOpen) requestAnimationFrame(() => inputRef.current?.focus());
	}, [o.open, focusOnOpen]);
	useEffect(() => {
		setActiveIndex(i => Math.min(i, Math.max(0, o.count - 1)));
	}, [o.count]);
	useEffect(() => {
		listRef.current?.querySelector(`[${optionAttr}="${activeIndex}"]`)?.scrollIntoView?.({ block: "nearest" });
	}, [activeIndex, optionAttr]);

	const optionId = (index: number) => `${listboxId}-option-${index}`;
	const activeId = o.count > 0 ? optionId(activeIndex) : undefined;
	const onKeyDown = (event: ReactKeyboardEvent<HTMLElement>) => {
		if (isImeKeyEvent(event) || o.onUnhandledKey?.(event)) return;
		if (o.ignoreHomeEnd && (event.key === "Home" || event.key === "End")) return;
		const target = listboxTarget(event.key, activeIndex, o.count, { wrap: false });
		if (target !== null) {
			event.preventDefault();
			setActiveIndex(target);
		} else if (event.key === "Enter") {
			event.preventDefault();
			if (o.count > 0 && activeIndex < o.count) o.onSelect(activeIndex);
		}
	};
	const rowProps = (index: number) => ({
		active: index === activeIndex,
		[optionAttr]: index,
		id: optionId(index),
		onMouseEnter: () => setActiveIndex(index),
	});
	const searchProps = (
		value: string,
		onValueChange: (next: string) => void,
		opts: {
			label: string;
			placeholder?: string;
			resetOnChange?: boolean;
			showActive?: boolean;
			bindKeyDown?: boolean;
		},
	) => ({
		controlSize: "lg" as const,
		label: opts.label,
		listbox: { id: listboxId, activeId: (opts.showActive ?? true) ? activeId : undefined },
		...(opts.bindKeyDown === false ? {} : { onKeyDown }),
		onValueChange: opts.resetOnChange
			? (next: string) => {
					onValueChange(next);
					setActiveIndex(0);
				}
			: onValueChange,
		placeholder: opts.placeholder ?? opts.label,
		ref: inputRef,
		value,
	});
	return {
		activeIndex,
		setActiveIndex,
		inputRef,
		listRef,
		listboxId,
		optionId,
		activeId,
		onKeyDown,
		rowProps,
		searchProps,
	};
}

export type PickerNav = ReturnType<typeof usePickerNav>;

export function RetryNotice(p: {
	failure: InlineFailure;
	onRetry?: () => void;
	retryLabel?: string;
	retryIcon?: ReactNode;
	retryVariant?: "secondary" | "ghost";
	disabled?: boolean;
	disabledReason?: string;
	className?: string;
	title?: ReactNode;
}) {
	const t = useT();
	return (
		<InlineNotice
			action={
				p.onRetry && (
					<Button
						disabled={p.disabled}
						disabledReason={p.disabledReason}
						icon={"retryIcon" in p ? p.retryIcon : <RotateCw />}
						onClick={p.onRetry}
						size="sm"
						variant={p.retryVariant ?? "secondary"}
					>
						{p.retryLabel ?? t("common.retry")}
					</Button>
				)
			}
			className={p.className ?? "px-3 py-6"}
			detail={p.failure.cause}
			live
			title={p.title ?? p.failure.message}
			tone="danger"
		/>
	);
}

export function PickerModal(p: {
	open: boolean;
	onClose: () => void;
	ariaLabel: string;
	header: ReactNode;
	headerLeading?: ReactNode;
	headerTrailing?: ReactNode;
	showEsc?: boolean;
	subHeader?: ReactNode;
	nav?: Pick<PickerNav, "listboxId" | "listRef">;
	listboxId?: string;
	listRef?: RefObject<HTMLDivElement | null>;
	listLabel?: string;
	listClassName?: string;
	showOptions: boolean;
	footer?: ReactNode;
	onKeyDown?: (event: ReactKeyboardEvent<HTMLDivElement>) => void;
	wrapperAttr?: Record<string, string>;
	children: ReactNode;
}) {
	return (
		<Modal
			ariaLabel={p.ariaLabel}
			bodyClassName="flex flex-col p-0"
			chromeless
			onClose={p.onClose}
			open={p.open}
			placement="top"
			size="picker"
		>
			<div className="flex min-h-0 flex-1 flex-col" onKeyDown={p.onKeyDown} {...p.wrapperAttr}>
				<div className="flex items-center gap-2.5 border-b border-(--sc-line) p-4">
					{p.headerLeading}
					<div className="min-w-0 flex-1">{p.header}</div>
					{p.headerTrailing}
					{(p.showEsc ?? true) && <Kbd shortcut="⎋" />}
				</div>
				{p.subHeader}
				<div
					aria-label={p.listLabel}
					className={p.listClassName ?? "min-h-0 flex-1 overflow-y-auto p-1.5"}
					id={p.nav?.listboxId ?? p.listboxId}
					ref={p.nav?.listRef ?? p.listRef}
					role={p.showOptions ? "listbox" : undefined}
				>
					{p.children}
				</div>
				{p.footer}
			</div>
		</Modal>
	);
}

export function PickerBodyState(p: {
	error?: InlineFailure | null;
	loading?: boolean;
	loadingLabel: string;
	skeletonClassName?: string;
	skeletonWidths?: readonly number[];
	errorClassName?: string;
	onRetry?: () => void;
	retryLabel?: string;
	retryIcon?: ReactNode;
	retryDisabled?: boolean;
	retryDisabledReason?: string;
	empty?: boolean;
	emptyTitle?: string;
	emptyIcon?: ReactNode;
	children: ReactNode;
}) {
	if (p.error)
		return (
			<RetryNotice
				className={p.errorClassName}
				disabled={p.retryDisabled}
				disabledReason={p.retryDisabledReason}
				failure={p.error}
				onRetry={p.onRetry}
				{...("retryIcon" in p ? { retryIcon: p.retryIcon } : {})}
				retryLabel={p.retryLabel}
			/>
		);
	if (p.loading)
		return (
			<SkeletonRows
				className={p.skeletonClassName ?? "py-2"}
				label={p.loadingLabel}
				widths={p.skeletonWidths ?? DEFAULT_SKELETON_WIDTHS}
			/>
		);
	if (p.empty && p.emptyTitle) return <EmptyState icon={p.emptyIcon} size="sm" title={p.emptyTitle} />;
	return <>{p.children}</>;
}

/** Opens above `box`, or above the active session's composer. */
export function ModelPickerModal(
	p: Pick<ModalProps, "open" | "ariaLabel" | "children"> & {
		onClose: () => void;
		box?: RefObject<HTMLElement | null>;
	},
) {
	const [anchor, setAnchor] = useState<ModalAnchor | null>(null);
	useLayoutEffect(() => {
		if (!p.open) return;
		const measure = () => {
			const box = (
				p.box?.current ?? document.querySelector('.omp-session-pane[data-active="true"] .omp-composer-box')
			)?.getBoundingClientRect();
			setAnchor(box && box.width > 0 && box.height > 0 ? { top: box.top, right: box.right } : null);
		};
		measure();
		window.addEventListener("resize", measure);
		return () => window.removeEventListener("resize", measure);
	}, [p.open, p.box]);
	return (
		<Modal
			anchor={anchor}
			ariaLabel={p.ariaLabel}
			backdrop={false}
			bodyClassName="flex flex-col p-0"
			chromeless
			onClose={p.onClose}
			open={p.open}
			placement={anchor ? "above" : "top"}
			size="picker-compact"
		>
			{p.children}
		</Modal>
	);
}

export function ModelSearchBar(p: {
	nav: PickerNav;
	query: string;
	onQueryChange: (value: string) => void;
	describedBy?: string;
	actions?: ReactNode;
	/** Closes the picker: a phone's sheet ends this row in the close button every other sheet has. */
	onClose?: () => void;
}) {
	const t = useT();
	const sheet = useShellMode() === "phone";
	return (
		<div className="flex shrink-0 items-center gap-1 border-b border-(--sc-line) p-1.5">
			<div className="min-w-0 flex-1">
				<SearchField
					aria-describedby={p.describedBy}
					className="focus:border-(--sc-line-control)! focus-visible:outline-none"
					controlSize="sm"
					data-dialog-nofocus={pickerSearchUsesKeyboard() ? undefined : ""}
					label={t("modelPicker.searchLabel")}
					listbox={{ id: p.nav.listboxId, activeId: p.nav.activeId }}
					onKeyDown={p.nav.onKeyDown}
					onValueChange={p.onQueryChange}
					placeholder={t("modelPicker.placeholder")}
					ref={p.nav.inputRef}
					value={p.query}
				/>
			</div>
			{p.actions}
			{sheet && p.onClose && (
				<IconButton
					data-model-picker-close
					icon={<X />}
					label={t("common.close")}
					onClick={p.onClose}
					size="lg"
					tooltip={false}
				/>
			)}
		</div>
	);
}

export function ModelRefreshButton(p: { disabled?: boolean; disabledReason?: string; onRefresh: () => unknown }) {
	const t = useT();
	const phone = useShellMode() === "phone";
	const [refreshing, setRefreshing] = useState(false);
	const refresh = async () => {
		setRefreshing(true);
		try {
			await p.onRefresh();
		} catch (error) {
			toastError({ title: t("modelPicker.refresh"), error });
		} finally {
			setRefreshing(false);
		}
	};
	return (
		<IconButton
			aria-busy={refreshing || undefined}
			data-model-refresh
			disabled={p.disabled || refreshing}
			disabledReason={p.disabled ? p.disabledReason : undefined}
			icon={refreshing ? <Spinner inheritColor spin /> : <RefreshCw />}
			label={t("modelPicker.refresh")}
			onClick={() => void refresh()}
			size={phone ? "lg" : "md"}
			variant="ghost"
		/>
	);
}

/** Says before the pick that the conversation outgrew a model, so it is compacted first. Undefined while it fits. */
export function useCompactsFirst(): (model: { contextWindow?: number | null }) => string | undefined {
	const t = useT();
	const contextUsage = useSessionStore(s => s.contextUsage);
	const canCompact = useSessionStore(s => s.canCompact);
	return model =>
		outgrows(model, { canCompact, contextUsage })
			? t("modelPicker.overContextHint", {
					current: formatTokens(contextUsage?.tokens),
					limit: formatTokens(model.contextWindow),
				})
			: undefined;
}

export function ModelOptionRow(p: {
	nav: PickerNav;
	optionIndex: number | undefined;
	isCurrent: boolean;
	disabled: boolean;
	onClick: () => void;
	leading: ReactNode;
	name: string;
	suffix?: string;
	suffixAttr?: boolean;
	muted?: boolean;
	badges?: ReactNode;
	contextWindow?: number | null;
	smallContext?: boolean;
	/** Why this pick compacts the conversation before it switches. */
	compactsFirst?: string;
	switching: boolean;
	rowAttrs?: Record<string, string | undefined>;
}) {
	const t = useT();
	return (
		<OptionRow
			active={p.optionIndex !== undefined && p.optionIndex === p.nav.activeIndex}
			data-model-option
			data-option-index={p.optionIndex}
			disabled={p.disabled}
			id={p.optionIndex === undefined ? undefined : p.nav.optionId(p.optionIndex)}
			onClick={p.onClick}
			onMouseEnter={() => p.optionIndex !== undefined && p.nav.setActiveIndex(p.optionIndex)}
			pointerMoves
			selected={p.isCurrent}
			size="xs"
			{...p.rowAttrs}
		>
			{p.leading}
			<span
				className={cx(
					"flex min-w-0 flex-1 items-baseline gap-1.5 text-sc-sm text-(--sc-text)",
					p.isCurrent && "font-medium",
					p.muted && "text-(--sc-text-muted)",
				)}
			>
				<span className="min-w-0 truncate">{p.name}</span>
				{p.suffix && (
					<span
						className="shrink-0 text-sc-2xs font-normal text-(--sc-text-muted) tabular-nums"
						data-model-suffix={p.suffixAttr ? "" : undefined}
					>
						{p.suffix}
					</span>
				)}
			</span>
			{p.badges}
			{p.contextWindow != null && (
				<span
					className={cx(
						"shrink-0 text-sc-2xs tabular-nums",
						p.smallContext ? "text-(--sc-warning)" : "text-(--sc-text-muted)",
					)}
				>
					{formatTokens(p.contextWindow, { trimZero: true })}
				</span>
			)}
			{p.compactsFirst && (
				<span
					aria-label={t("modelPicker.overContext")}
					className="flex shrink-0 text-(--sc-warning)"
					data-model-compacts-first
					role="img"
					title={p.compactsFirst}
				>
					<TriangleAlert aria-hidden className="size-(--sc-icon-sm)" />
				</span>
			)}
			{p.switching && <Spinner size="sm" spin />}
			{p.isCurrent && (
				<Check
					aria-label={t("modelPicker.current")}
					className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-secondary)"
				/>
			)}
		</OptionRow>
	);
}

/**
 * The picker's foot: the thinking slider with the speed toggles at the end of its header, or, for a model that does
 * not reason but has a faster tier, the toggles alone beside their name.
 */
export function ModelEffortRows({
	supportsThinking,
	show = true,
	levels,
}: {
	supportsThinking: boolean;
	show?: boolean;
	levels?: ComponentProps<typeof ThinkingLevelField>["levels"];
}) {
	const t = useT();
	const hasSpeedModes = useSpeedModeOptions().length > 0;
	if (!show) return null;
	const speed = hasSpeedModes && (
		<span className="flex shrink-0" data-model-picker-speed>
			<SpeedModeField />
		</span>
	);
	if (supportsThinking)
		return (
			<div className="shrink-0 border-t border-(--sc-line) px-3 pt-1.5 pb-2" data-model-picker-thinking>
				<ThinkingLevelField end={speed} levels={levels} />
			</div>
		);
	if (!speed) return null;
	return (
		<div className="flex shrink-0 items-center gap-2 border-t border-(--sc-line) px-3 py-1.5">
			<span className="min-w-0 flex-1 truncate text-sc-sm font-medium text-(--sc-text)">
				{t("input.speed.label")}
			</span>
			{speed}
		</div>
	);
}

type BtnProps = Omit<ComponentProps<typeof Button>, "children" | "variant"> & {
	[attr: `data-${string}`]: string | boolean | undefined;
};

export function DialogFooterActions(p: {
	onCancel: () => void;
	cancelLabel?: string;
	cancelVariant?: "ghost" | "secondary";
	cancelProps?: BtnProps;
	submitLabel?: string;
	submitProps?: BtnProps;
	size?: "sm" | "md";
	leading?: ReactNode;
}) {
	const t = useT();
	return (
		<>
			{p.leading}
			<Button
				onClick={p.onCancel}
				size={p.size}
				type="button"
				variant={p.cancelVariant ?? "ghost"}
				{...p.cancelProps}
			>
				{p.cancelLabel ?? t("common.cancel")}
			</Button>
			{p.submitLabel && (
				<Button size={p.size} type="button" variant="primary" {...p.submitProps}>
					{p.submitLabel}
				</Button>
			)}
		</>
	);
}

export function requireRpc<T>(response: RpcResponse): T {
	if (!response.success) throw response;
	return response.data as T;
}

/** Runs a guarded async action with a `busy` flag and automatic `toastError` reporting. */
export function useBusyAction() {
	const [busy, setBusy] = useState(false);
	const run = async (errorTitle: string | null, action: () => Promise<void>) => {
		if (busy) return;
		setBusy(true);
		try {
			await action();
		} catch (error) {
			if (errorTitle) toastError({ title: errorTitle, error });
		} finally {
			setBusy(false);
		}
	};
	return { busy, setBusy, run };
}

export function useSidecarLoader<T>(o: {
	open: boolean;
	ready: boolean;
	notConnectedMessage: string;
	failMessage: string;
	load: () => Promise<T>;
	initialLoading?: boolean;
	onOpen?: () => void;
}) {
	const [data, setData] = useState<T | null>(null);
	const [loading, setLoading] = useState(o.initialLoading ?? false);
	const [error, setError] = useState<InlineFailure | null>(null);
	const [attempt, setAttempt] = useState(0);
	const retry = useCallback(() => setAttempt(count => count + 1), []);

	// biome-ignore lint/correctness/useExhaustiveDependencies: `attempt` triggers manual retries.
	useEffect(() => {
		if (!o.open) return;
		o.onOpen?.();
		setError(null);
		if (!o.ready) {
			setError({ message: o.notConnectedMessage });
			setLoading(false);
			return;
		}
		setLoading(true);
		let cancelled = false;
		void o
			.load()
			.then(value => !cancelled && setData(value))
			.catch(cause => !cancelled && setError(inlineFailure(cause, o.failMessage)))
			.finally(() => !cancelled && setLoading(false));
		return () => {
			cancelled = true;
		};
	}, [attempt, o.open, o.ready]);

	return { data, setData, loading, error, setError, retry };
}
