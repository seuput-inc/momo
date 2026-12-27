/**
 * Session tree sheet: visual branch graph of the session (`get_session_tree` RPC) with
 * pan/zoom, cosmetic per-session node dragging, filter modes, per-node label editing,
 * keyboard navigation (↑/↓, Enter / Shift+Enter, L), and switch / branch / fork actions.
 */

import {
	Bot,
	CornerDownLeft,
	ExternalLink,
	GitBranch,
	GitFork,
	Info,
	Maximize,
	MoreHorizontal,
	Play,
	RotateCcw,
	Tag,
	User,
	ZoomIn,
	ZoomOut,
} from "lucide-react";
import type { MouseEvent as ReactMouseEvent, PointerEvent as ReactPointerEvent } from "react";
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { RpcForkFromResult, RpcSwitchLeafResult } from "../../../shared/rpc-types";
import { hydrateSession, hydrateTabSession } from "../../hooks/use-rpc-events";
import { routeToSessionOwner } from "../../hooks/use-session-switch";
import { cx, formatClock, formatTimeAgo } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { markdownPlainText } from "../../lib/markdown-plain";
import { branchSessionFromEntry, fileBranchDraft } from "../../lib/messages";
import { useTabRpc } from "../../lib/tab-rpc";
import { useIsBotTab } from "../../stores/bots";
import { useSessionStore } from "../../stores/session";
import { useRuntimeTabId } from "../../stores/session-runtime-context";
import { useTabsStore } from "../../stores/tabs";
import { toast, toastError } from "../../stores/toast";
import {
	Badge,
	Button,
	EmptyState,
	IconButton,
	Input,
	MenuButton,
	Select,
	SettingInfo,
	Sheet,
	Spinner,
} from "../common";
import { PanelToolbar } from "./PanelChrome";
import { causeMessage, useLatest } from "./panel-hooks";
import { PanelRetryNotice } from "./panel-primitives";
import {
	buildSessionTreeLayout,
	type SessionTreeEntry,
	type SessionTreeLayoutNode,
	type SessionTreeResult,
	sessionTreeEdgePath,
	TREE_NODE_HEIGHT,
	TREE_NODE_WIDTH,
	TREE_ROOT_HEIGHT,
} from "./session-tree-layout";

interface SessionTreeModel {
	entries: SessionTreeEntry[];
	activeLeafId: string | null;
}

type DragOffsets = Record<string, { dx: number; dy: number }>;
type TreeFilterMode = "all" | "current" | "user" | "labeled";
type NodeAction = "switch" | "branch" | "fork";

interface DragState {
	kind: "pan" | "node";
	pointerId: number;
	entryId?: string;
	startX: number;
	startY: number;
	baseX: number;
	baseY: number;
	moved: boolean;
}

const dragOffsetsBySession = new Map<string, DragOffsets>();
const MIN_ZOOM = 0.25;
const MAX_ZOOM = 2.5;
const MIN_INITIAL_ZOOM = 0.7;
const VIEW_INSET = 16;
const CULL_MARGIN = 160;
const clampZoom = (k: number) => Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, k));
const nodeHeight = (node: SessionTreeLayoutNode) => (node.entry === null ? TREE_ROOT_HEIGHT : TREE_NODE_HEIGHT);
const TREE_FILTER_MODES: readonly TreeFilterMode[] = ["all", "current", "user", "labeled"];

const ROLE_META = {
	user: { labelKey: "sessionTree.role.user", className: "text-(--sc-info)", Icon: User },
	assistant: { labelKey: "sessionTree.role.assistant", className: "text-(--sc-text-muted)", Icon: Bot },
	system: { labelKey: "sessionTree.role.system", className: "text-(--sc-text-subtle)", Icon: Info },
} as const;
const roleMeta = (role: string) => ROLE_META[role as keyof typeof ROLE_META] ?? ROLE_META.system;

function nearestAncestor(
	byId: Map<string, SessionTreeEntry>,
	startId: string | null,
	keep: Set<string>,
): string | null {
	let current = startId;
	for (let guard = 0; current && guard < 100_000; guard++) {
		if (keep.has(current)) return current;
		current = byId.get(current)?.parentId ?? null;
	}
	return null;
}

function filterTreeEntries(entries: SessionTreeEntry[], mode: TreeFilterMode): SessionTreeEntry[] {
	if (mode === "all") return entries;
	const keep = new Set(
		entries
			.filter(
				e =>
					(mode === "current" && e.onActiveBranch) ||
					(mode === "user" && e.role === "user") ||
					(mode === "labeled" && e.label !== undefined),
			)
			.map(e => e.entryId),
	);
	const byId = new Map(entries.map(e => [e.entryId, e]));
	return entries
		.filter(e => keep.has(e.entryId))
		.map(e => ({ ...e, parentId: nearestAncestor(byId, e.parentId, keep) }));
}

function NodeMetaHeader({
	entry,
	head,
	variant,
}: {
	entry: SessionTreeEntry;
	head: boolean;
	variant: "card" | "detail";
}) {
	const t = useT();
	const { labelKey, className, Icon } = roleMeta(entry.role);
	const isCard = variant === "card";
	return (
		<div
			className={isCard ? "flex min-w-0 items-center gap-1.5 pr-7" : "flex flex-wrap items-center gap-x-2 gap-y-1"}
		>
			<Icon aria-hidden className={cx("size-(--sc-icon-sm) shrink-0", className)} />
			<span
				className={cx(
					"text-sc-xs",
					isCard ? "shrink-0 font-medium" : "font-semibold tracking-wide uppercase",
					className,
				)}
			>
				{t(labelKey)}
			</span>
			{entry.timestamp > 0 && (
				<span
					className={cx("text-sc-xs text-(--sc-text-subtle)", isCard && "shrink-0 tabular-nums")}
					title={isCard ? formatClock(entry.timestamp) : undefined}
				>
					{isCard ? formatTimeAgo(entry.timestamp) : formatClock(entry.timestamp)}
				</span>
			)}
			{entry.label && (
				<Badge className={isCard ? "min-w-0 max-w-24 truncate" : undefined} variant="info">
					{entry.label}
				</Badge>
			)}
			{head &&
				(isCard ? (
					<span className="ml-auto shrink-0">
						<Badge variant="success">{t("sessionTree.head")}</Badge>
					</span>
				) : (
					<Badge variant="success">{t("sessionTree.head")}</Badge>
				))}
			{!isCard && !entry.onActiveBranch && <Badge variant="muted">{t("sessionTree.inactiveBranch")}</Badge>}
		</div>
	);
}

const SessionTreeNodeCard = memo(function SessionTreeNodeCard({
	entry,
	head,
	selected,
	x,
	y,
	branching,
	botSession,
	onAction,
	ready = true,
}: {
	entry: SessionTreeEntry;
	head: boolean;
	selected: boolean;
	x: number;
	y: number;
	branching: string | null;
	botSession: boolean;
	onAction: (action: NodeAction, entryId: string) => void;
	ready?: boolean;
}) {
	const t = useT();
	const actionDisabled = !ready || branching !== null;
	const unavailable = !ready ? t("sessionTree.notConnected") : undefined;
	return (
		<div
			className={cx(
				"group absolute flex cursor-grab flex-col rounded-(--sc-radius-md) border bg-(--sc-surface-sidebar) px-3 py-2 transition-colors duration-(--sc-duration-fast) ease-(--sc-ease-standard)",
				entry.onActiveBranch ? "border-(--sc-line-strong)" : "border-(--sc-line)",
				selected && "ring-2 ring-(--sc-focus-ring)",
			)}
			data-tree-node={entry.entryId}
			title={entry.entryId}
			style={{ left: x, top: y, width: TREE_NODE_WIDTH, height: TREE_NODE_HEIGHT }}
		>
			<NodeMetaHeader entry={entry} head={head} variant="card" />
			<p
				className={cx(
					"mt-1 line-clamp-2 text-sc-sm",
					entry.textPreview ? "text-(--sc-text)" : "text-(--sc-text-subtle)",
				)}
				data-tree-node-empty={entry.textPreview ? undefined : ""}
			>
				{entry.textPreview ? markdownPlainText(entry.textPreview) : t("sessionTree.noText")}
			</p>
			<span className="absolute top-1.5 right-1.5" onPointerDown={e => e.stopPropagation()}>
				<MenuButton
					align="end"
					className={cx(
						"transition-opacity duration-(--sc-duration-fast) ease-(--sc-ease-standard)",
						selected || branching === entry.entryId
							? "opacity-100"
							: "opacity-0 group-focus-within:opacity-100 group-hover:opacity-100 aria-expanded:opacity-100 [@media(hover:none)]:opacity-100",
					)}
					disabled={branching !== null}
					icon={branching === entry.entryId ? <Spinner inheritColor size="sm" /> : <MoreHorizontal />}
					items={[
						{
							id: "switch",
							label: t("sessionTree.switchHere"),
							icon: CornerDownLeft,
							disabled: actionDisabled,
							disabledReason: unavailable,
							onSelect: () => onAction("switch", entry.entryId),
						},
						...(botSession
							? []
							: [
									{
										id: "branch",
										label: t("sessionTree.branchFromHere"),
										icon: GitBranch,
										disabled: actionDisabled || entry.role !== "user",
										disabledReason:
											unavailable ?? (entry.role !== "user" ? t("sessionTree.branchUserOnly") : undefined),
										onSelect: () => onAction("branch", entry.entryId),
									},
									{
										id: "fork",
										label: t("sessionTree.openInNewWindow"),
										icon: ExternalLink,
										disabled: actionDisabled,
										disabledReason: unavailable,
										onSelect: () => onAction("fork", entry.entryId),
									},
								]),
					]}
					label={t("sessionTree.actions")}
					size="sm"
					variant="ghost"
				/>
			</span>
		</div>
	);
});

const clampPan = (t: number, pos: number, span: number, viewSpan: number) => {
	const margin = 48;
	if (pos < margin) return t + (margin - pos);
	if (pos + span > viewSpan - margin) return t - (pos + span - (viewSpan - margin));
	return t;
};

/** The Session tree sheet; a switch or a branch that moves the session closes it. */
export function SessionTreeSheet({ open, onClose }: { open: boolean; onClose: () => void }) {
	const t = useT();
	const tabRpc = useTabRpc();
	const tabId = useRuntimeTabId();
	const botSession = useIsBotTab(tabId);
	const sessionName = useSessionStore(s => s.sessionName);
	const sessionId = useSessionStore(s => s.sessionId);
	const sidecarReady = useSessionStore(s => s.status) === "ready";
	const sessionKey = sessionId || "session";
	const unavailable = !sidecarReady ? t("sessionTree.notConnected") : undefined;

	const [model, setModel] = useState<SessionTreeModel | null>(null);
	const [loading, setLoading] = useState(false);
	const [branching, setBranching] = useState<string | null>(null);
	const [error, setError] = useState<string | null>(null);
	const [selectedId, setSelectedId] = useState<string | null>(null);
	const [filterMode, setFilterMode] = useState<TreeFilterMode>("all");
	const [labelEdit, setLabelEdit] = useState<{ id: string; draft: string } | null>(null);
	const [savingLabel, setSavingLabel] = useState(false);
	const [offsets, setOffsets] = useState<DragOffsets>({});
	const [attempt, setAttempt] = useState(0);
	const [transform, setTransform] = useState({ x: 0, y: 0, k: 1 });
	const [size, setSize] = useState({ w: 0, h: 0 });
	const [activeDrag, setActiveDrag] = useState<"pan" | "node" | null>(null);

	const containerRef = useRef<HTMLDivElement>(null);
	const dragRef = useRef<DragState | null>(null);
	const transformRef = useLatest(transform);
	const sizeRef = useLatest(size);
	const offsetsRef = useLatest(offsets);
	const needsInitialViewRef = useRef(true);

	// biome-ignore lint/correctness/useExhaustiveDependencies: retry re-reads by bump
	useEffect(() => {
		if (!sidecarReady) {
			setModel(null);
			setError(t("sessionTree.notConnected"));
			setLoading(false);
			return;
		}
		setLoading(true);
		setError(null);
		setBranching(null);
		setSelectedId(null);
		setFilterMode("all");
		setLabelEdit(null);
		setOffsets(dragOffsetsBySession.get(sessionKey) ?? {});
		needsInitialViewRef.current = true;
		let cancelled = false;
		tabRpc
			.getSessionTree()
			.then(response => {
				if (cancelled) return;
				if (!response.success) throw new Error(response.error);
				const data = response.data as SessionTreeResult | undefined;
				setModel({ entries: data?.tree ?? [], activeLeafId: data?.activeLeafId ?? null });
			})
			.catch(cause => {
				if (!cancelled) {
					setModel(null);
					setError(causeMessage(cause));
				}
			})
			.finally(() => {
				if (!cancelled) setLoading(false);
			});
		return () => {
			cancelled = true;
		};
	}, [attempt, sessionKey, sidecarReady, t, tabRpc]);

	const filteredEntries = useMemo(
		() => (model ? filterTreeEntries(model.entries, filterMode) : []),
		[model, filterMode],
	);
	const layout = useMemo(() => (model ? buildSessionTreeLayout(filteredEntries) : null), [model, filteredEntries]);
	const nodeById = useMemo(
		() => new Map<string, SessionTreeLayoutNode>(layout?.nodes.map(node => [node.id, node]) ?? []),
		[layout],
	);

	useEffect(() => {
		if (!selectedId || !model) return;
		const survivors = new Set(filteredEntries.map(e => e.entryId));
		if (survivors.has(selectedId)) return;
		const byId = new Map(model.entries.map(e => [e.entryId, e]));
		setSelectedId(nearestAncestor(byId, byId.get(selectedId)?.parentId ?? null, survivors));
	}, [filteredEntries, model, selectedId]);

	useEffect(() => {
		if (labelEdit && labelEdit.id !== selectedId) setLabelEdit(null);
	}, [selectedId, labelEdit]);

	const canvasReady = !error && !loading && layout !== null && layout.nodeCount > 0;
	const isHead = (entry: SessionTreeEntry) => entry.isLeaf || entry.entryId === model?.activeLeafId;

	const zoomAt = useCallback(
		(sx: number, sy: number, factor: number) => {
			const base = transformRef.current;
			const k = clampZoom(base.k * factor);
			setTransform({ k, x: sx - ((sx - base.x) / base.k) * k, y: sy - ((sy - base.y) / base.k) * k });
		},
		[transformRef],
	);

	useEffect(() => {
		if (!canvasReady || !containerRef.current) return;
		const el = containerRef.current;
		const onWheel = (event: WheelEvent) => {
			event.preventDefault();
			const rect = el.getBoundingClientRect();
			zoomAt(event.clientX - rect.left, event.clientY - rect.top, Math.exp(-event.deltaY * 0.0015));
		};
		el.addEventListener("wheel", onWheel, { passive: false });
		if (typeof ResizeObserver !== "function") {
			setSize({ w: el.clientWidth || 960, h: el.clientHeight || 640 });
			return () => el.removeEventListener("wheel", onWheel);
		}
		const observer = new ResizeObserver(entries => {
			const rect = entries[0]?.contentRect;
			if (rect) setSize({ w: rect.width, h: rect.height });
		});
		observer.observe(el);
		return () => {
			el.removeEventListener("wheel", onWheel);
			observer.disconnect();
		};
	}, [canvasReady, zoomAt]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: isHead reads model, already a dep via layout
	useEffect(() => {
		if (!layout || size.w === 0 || !needsInitialViewRef.current) return;
		needsInitialViewRef.current = false;
		const k = clampZoom(Math.min(1, Math.max(MIN_INITIAL_ZOOM, (size.w - 2 * VIEW_INSET) / layout.width)));
		const head = layout.nodes.find(node => node.entry !== null && isHead(node.entry));
		const width = layout.width * k;
		const height = layout.height * k;
		const x = width <= size.w || !head ? (size.w - width) / 2 : size.w / 2 - (head.x + TREE_NODE_WIDTH / 2) * k;
		const y = height <= size.h - 2 * VIEW_INSET ? (size.h - height) / 2 : size.h - height - 2 * VIEW_INSET;
		setTransform({ k, x, y });
	}, [layout, size]);

	const fitToView = useCallback(() => {
		if (!layout || sizeRef.current.w === 0) return;
		const { w, h } = sizeRef.current;
		const k = clampZoom(Math.min((w - 48) / layout.width, (h - 48) / layout.height, 1));
		setTransform({ k, x: (w - layout.width * k) / 2, y: (h - layout.height * k) / 2 });
	}, [layout, sizeRef]);

	const prevFilterRef = useRef(filterMode);
	useEffect(() => {
		if (prevFilterRef.current === filterMode) return;
		prevFilterRef.current = filterMode;
		if (canvasReady) fitToView();
	}, [filterMode, canvasReady, fitToView]);

	const runNodeAction = async (
		entryId: string,
		failKey: "sessionTree.branchFailed" | "sessionTree.switchFailed" | "sessionTree.forkFailed",
		fn: () => Promise<unknown>,
	) => {
		if (!sidecarReady || branching !== null) return;
		setBranching(entryId);
		try {
			await fn();
		} catch (cause) {
			toastError({ title: t(failKey), error: cause });
		} finally {
			setBranching(null);
		}
	};

	const branchFrom = (entryId: string) => {
		if (model?.entries.find(e => e.entryId === entryId)?.role !== "user") return Promise.resolve();
		return runNodeAction(entryId, "sessionTree.branchFailed", async () => {
			if ((await branchSessionFromEntry(entryId)) === "cancelled")
				toast({ variant: "info", message: t("sessionTree.branchCancelled") });
			else onClose();
		});
	};

	const switchToLeaf = async (entryId: string, summarize = false) => {
		if (!sidecarReady || branching !== null) return;
		const sessionFile = useSessionStore.getState().sessionFile;
		if (sessionFile) {
			try {
				const owner = await window.omp.tabs.getSessionOwner(sessionFile);
				if (owner && owner.tabId !== useTabsStore.getState().activeTabId) {
					await routeToSessionOwner(owner, sessionFile);
					return onClose();
				}
			} catch {}
		}
		await runNodeAction(entryId, "sessionTree.switchFailed", async () => {
			const response = await tabRpc.switchLeaf(entryId, summarize ? { summarize: true } : undefined);
			if (!response.success) return toastError({ title: t("sessionTree.switchFailed"), error: response });
			const data = response.data as RpcSwitchLeafResult | undefined;
			if (!data) return;
			if (data.cancelled) return toast({ variant: "info", message: t("sessionTree.branchCancelled") });
			if (data.editorText !== undefined)
				window.dispatchEvent(
					new CustomEvent("omp:fill-composer", { detail: { text: data.editorText, images: data.editorImages } }),
				);
			await (tabId ? hydrateTabSession(tabId) : hydrateSession());
			onClose();
		});
	};

	const forkFromNode = (entryId: string) =>
		runNodeAction(entryId, "sessionTree.forkFailed", async () => {
			const response = await tabRpc.forkFrom(entryId);
			if (!response.success) return toastError({ title: t("sessionTree.forkFailed"), error: response });
			const data = response.data as RpcForkFromResult | undefined;
			if (!data?.sessionPath) return;
			fileBranchDraft(data, useTabsStore.getState().tabs.find(tab => tab.id === tabId)?.device);
			const opened = await window.omp.sessions.openInNewWindow({ sessionPath: data.sessionPath });
			toast({
				variant: opened ? "success" : "error",
				message: t(opened ? "sessionTree.forkedOpened" : "sidebar.openFailed"),
			});
		});

	const startLabelEdit = (entryId: string) => {
		if (!sidecarReady) return;
		setLabelEdit({ id: entryId, draft: model?.entries.find(e => e.entryId === entryId)?.label ?? "" });
	};

	const commitLabelEdit = async () => {
		if (!sidecarReady || !labelEdit || savingLabel) return;
		const { id: entryId, draft } = labelEdit;
		const label = draft.trim() || undefined;
		setLabelEdit(null);
		const previous = model?.entries.find(e => e.entryId === entryId)?.label;
		if (label === previous) return;
		const applyLabel = (value: string | undefined) =>
			setModel(
				cur =>
					cur && { ...cur, entries: cur.entries.map(e => (e.entryId === entryId ? { ...e, label: value } : e)) },
			);
		const fail = (err: unknown) => {
			applyLabel(previous);
			toastError({ title: t("sessionTree.labelFailed"), error: err });
		};
		applyLabel(label);
		setSavingLabel(true);
		try {
			const response = await tabRpc.setEntryLabel(entryId, label);
			if (!response.success) fail(response);
		} catch (cause) {
			fail(cause);
		} finally {
			setSavingLabel(false);
		}
	};

	const onPointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
		if (event.button !== 0 || !layout) return;
		const entryId =
			(event.target instanceof Element ? event.target.closest("[data-tree-node]") : null)?.getAttribute(
				"data-tree-node",
			) ?? undefined;
		containerRef.current?.setPointerCapture?.(event.pointerId);
		const base = entryId ? offsetsRef.current[entryId] : null;
		dragRef.current = {
			kind: entryId ? "node" : "pan",
			pointerId: event.pointerId,
			entryId,
			startX: event.clientX,
			startY: event.clientY,
			baseX: entryId ? (base?.dx ?? 0) : transformRef.current.x,
			baseY: entryId ? (base?.dy ?? 0) : transformRef.current.y,
			moved: false,
		};
	};

	const onPointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
		const drag = dragRef.current;
		if (!drag || event.pointerId !== drag.pointerId) return;
		const dx = event.clientX - drag.startX;
		const dy = event.clientY - drag.startY;
		if (!drag.moved) {
			if (Math.hypot(dx, dy) < 5) return;
			drag.moved = true;
			setActiveDrag(drag.kind);
		}
		if (drag.kind === "pan") setTransform(cur => ({ ...cur, x: drag.baseX + dx, y: drag.baseY + dy }));
		else if (drag.entryId) {
			const id = drag.entryId;
			const k = transformRef.current.k;
			setOffsets(cur => {
				const next = { ...cur, [id]: { dx: drag.baseX + dx / k, dy: drag.baseY + dy / k } };
				dragOffsetsBySession.set(sessionKey, next);
				return next;
			});
		}
	};

	const onPointerUp = (event: ReactPointerEvent<HTMLDivElement>) => {
		const drag = dragRef.current;
		if (!drag || event.pointerId !== drag.pointerId) return;
		dragRef.current = null;
		setActiveDrag(null);
		if (containerRef.current?.hasPointerCapture?.(event.pointerId))
			containerRef.current.releasePointerCapture(event.pointerId);
		if (!drag.moved) setSelectedId(drag.entryId ? cur => (cur === drag.entryId ? null : drag.entryId!) : null);
	};

	const latestRef = useLatest({
		filteredEntries,
		selectedId,
		branching,
		model,
		nodeById,
		switchToLeaf,
		branchFrom,
		forkFromNode,
		startLabelEdit,
	});

	const ensureNodeVisible = useCallback(
		(entryId: string) => {
			const node = latestRef.current.nodeById.get(entryId);
			const { w, h } = sizeRef.current;
			if (!node || w === 0 || h === 0) return;
			const off = offsetsRef.current[entryId];
			const base = transformRef.current;
			const tx = clampPan(base.x, (node.x + (off?.dx ?? 0)) * base.k + base.x, TREE_NODE_WIDTH * base.k, w);
			const ty = clampPan(base.y, (node.y + (off?.dy ?? 0)) * base.k + base.y, TREE_NODE_HEIGHT * base.k, h);
			if (tx !== base.x || ty !== base.y) setTransform({ ...base, x: tx, y: ty });
		},
		[latestRef, offsetsRef, sizeRef, transformRef],
	);

	useEffect(() => {
		if (!open || !canvasReady) return;
		const onKeyDown = (event: KeyboardEvent) => {
			if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey) return;
			const element = event.target as HTMLElement | null;
			const tag = element?.tagName;
			if (tag === "INPUT" || tag === "TEXTAREA" || element?.isContentEditable) return;
			// ime-ok: editable targets returned above, so no composition is live on this path.
			const ctx = latestRef.current;
			if (event.key === "ArrowDown" || event.key === "ArrowUp") {
				const entries = ctx.filteredEntries;
				if (entries.length === 0) return;
				event.preventDefault();
				const delta = event.key === "ArrowDown" ? 1 : -1;
				const index = entries.findIndex(e => e.entryId === ctx.selectedId);
				const next =
					index === -1 ? (delta > 0 ? 0 : entries.length - 1) : (index + delta + entries.length) % entries.length;
				const entryId = entries[next]!.entryId;
				setSelectedId(entryId);
				ensureNodeVisible(entryId);
			} else if (event.key === "Enter" && tag !== "BUTTON" && ctx.selectedId && ctx.branching === null) {
				event.preventDefault();
				void ctx.switchToLeaf(ctx.selectedId, event.shiftKey);
			} else if ((event.key === "l" || event.key === "L") && tag !== "BUTTON" && ctx.selectedId && ctx.model) {
				event.preventDefault();
				ctx.startLabelEdit(ctx.selectedId);
			}
		};
		document.addEventListener("keydown", onKeyDown);
		return () => document.removeEventListener("keydown", onKeyDown);
	}, [open, canvasReady, ensureNodeVisible, latestRef]);

	const positions = new Map(
		layout?.nodes.map(node => [
			node.id,
			{ x: node.x + (offsets[node.id]?.dx ?? 0), y: node.y + (offsets[node.id]?.dy ?? 0) },
		]) ?? [],
	);
	const view = {
		x0: -transform.x / transform.k - CULL_MARGIN,
		y0: -transform.y / transform.k - CULL_MARGIN,
		x1: (-transform.x + size.w) / transform.k + CULL_MARGIN,
		y1: (-transform.y + size.h) / transform.k + CULL_MARGIN,
	};
	const visibleNodes = (layout?.nodes ?? []).filter(node => {
		const pos = positions.get(node.id);
		return (
			pos !== undefined &&
			pos.x + TREE_NODE_WIDTH >= view.x0 &&
			pos.x <= view.x1 &&
			pos.y + nodeHeight(node) >= view.y0 &&
			pos.y <= view.y1
		);
	});
	const renderedEdges = (layout?.edges ?? []).flatMap(edge => {
		const parent = nodeById.get(edge.parentId);
		const p1 = positions.get(edge.parentId);
		const p2 = positions.get(edge.childId);
		if (!parent || !p1 || !p2) return [];
		const [x1, y1, x2, y2] = [
			p1.x + TREE_NODE_WIDTH / 2,
			p1.y + nodeHeight(parent),
			p2.x + TREE_NODE_WIDTH / 2,
			p2.y,
		];
		if (
			Math.max(x1, x2) < view.x0 ||
			Math.min(x1, x2) > view.x1 ||
			Math.max(y1, y2) < view.y0 ||
			Math.min(y1, y2) > view.y1
		)
			return [];
		return [{ id: edge.id, d: sessionTreeEdgePath(x1, y1, x2, y2), childId: edge.childId }];
	});

	const selectedEntry = selectedId ? (model?.entries.find(e => e.entryId === selectedId) ?? null) : null;
	const onNodeAction = useCallback(
		(action: NodeAction, entryId: string) => {
			const ctx = latestRef.current;
			void (action === "switch" ? ctx.switchToLeaf : action === "branch" ? ctx.branchFrom : ctx.forkFromNode)(
				entryId,
			);
		},
		[latestRef],
	);
	const zoomCenter = (factor: number) => zoomAt(sizeRef.current.w / 2, sizeRef.current.h / 2, factor);

	return (
		<Sheet
			bodyClassName="flex flex-col"
			onClose={() => (labelEdit ? setLabelEdit(null) : onClose())}
			open={open}
			size="lg"
			title={t("sessionTree.title")}
		>
			<div className="flex min-h-0 flex-1 flex-col" data-view-sheet="tree">
				<PanelToolbar className="flex-col items-stretch">
					<span
						className="min-w-0 truncate text-sc-sm text-(--sc-text-muted)"
						title={sessionName ?? sessionId ?? undefined}
					>
						{sessionName ?? t("sessionTree.untitled")}
					</span>
					{model && model.entries.length > 0 && (
						<div className="flex flex-wrap items-center gap-x-2 gap-y-1">
							<Select
								value={filterMode}
								aria-label={t("sessionTree.filter.group")}
								controlSize="sm"
								onChange={e => setFilterMode(e.target.value as TreeFilterMode)}
								options={TREE_FILTER_MODES.map(id => ({ value: id, label: t(`sessionTree.filter.${id}`) }))}
							/>
							{layout && layout.nodeCount > 0 && (
								<span className="ml-auto text-sc-xs text-(--sc-text-muted)">
									{filterMode === "all"
										? t("sessionTree.messageCount", { count: layout.nodeCount })
										: t("sessionTree.shownOfTotal", { shown: layout.nodeCount, total: model.entries.length })}
									{layout.forkCount > 0 && ` · ${t("sessionTree.forkCount", { count: layout.forkCount })}`}
								</span>
							)}
						</div>
					)}
				</PanelToolbar>
				{error ? (
					<PanelRetryNotice
						className="px-4"
						detail={error}
						onRetry={() => setAttempt(count => count + 1)}
						retryDisabled={!sidecarReady}
						retryDisabledReason={unavailable}
						title={t("sessionTree.loadFailed")}
					/>
				) : loading || !layout ? (
					<div className="flex flex-1 items-center justify-center">
						<Spinner label={t("sessionTree.loading")} size="sm" />
					</div>
				) : layout.nodeCount === 0 ? (
					<div className="flex flex-1 items-center justify-center">
						<EmptyState
							actions={
								model && model.entries.length > 0 ? (
									<Button onClick={() => setFilterMode("all")} size="sm" variant="secondary">
										{t("sessionTree.filter.all")}
									</Button>
								) : undefined
							}
							icon={<GitFork />}
							size="sm"
							title={t(model && model.entries.length > 0 ? "sessionTree.noFilterMatch" : "sessionTree.empty")}
						/>
					</div>
				) : (
					<div
						aria-label={t("sessionTree.canvasAria")}
						className={cx(
							"relative min-h-0 flex-1 touch-none overflow-hidden focus-visible:outline-(length:--sc-focus-width) focus-visible:-outline-offset-(--sc-focus-width) focus-visible:outline-(--sc-focus-ring)",
							activeDrag === "pan" ? "cursor-grabbing" : "cursor-grab",
						)}
						onDoubleClick={(e: ReactMouseEvent<HTMLDivElement>) => {
							if (!(e.target instanceof Element && e.target.closest("[data-tree-node]"))) fitToView();
						}}
						onPointerCancel={onPointerUp}
						onPointerDown={onPointerDown}
						onPointerMove={onPointerMove}
						onPointerUp={onPointerUp}
						ref={containerRef}
						role="application"
						tabIndex={0}
					>
						{size.w > 0 && (
							<div
								className="absolute top-0 left-0"
								style={{
									width: layout.width,
									height: layout.height,
									transform: `translate(${transform.x}px, ${transform.y}px) scale(${transform.k})`,
									transformOrigin: "0 0",
								}}
							>
								<svg aria-hidden className="absolute top-0 left-0" height={layout.height} width={layout.width}>
									<defs>
										<marker
											id="session-tree-arrow"
											markerHeight="6"
											markerWidth="6"
											orient="auto"
											refX="5"
											refY="3"
										>
											<path d="M 0 0 L 6 3 L 0 6 z" fill="context-stroke" />
										</marker>
									</defs>
									{renderedEdges.map(edge => {
										const active = nodeById.get(edge.childId)?.entry?.onActiveBranch === true;
										const sel = edge.childId === selectedId;
										return (
											<path
												d={edge.d}
												fill="none"
												key={edge.id}
												markerEnd="url(#session-tree-arrow)"
												stroke={sel ? "var(--sc-info)" : active ? "var(--sc-accent)" : "var(--sc-line)"}
												strokeWidth={active || sel ? 1.75 : 1.25}
											/>
										);
									})}
								</svg>
								{visibleNodes.map(node => {
									const pos = positions.get(node.id) ?? { x: node.x, y: node.y };
									return node.entry === null ? (
										<div
											key={node.id}
											className="absolute flex items-center gap-1.5 rounded-(--sc-radius-md) border border-dashed border-(--sc-line) px-2"
											style={{ left: pos.x, top: pos.y, width: TREE_NODE_WIDTH, height: TREE_ROOT_HEIGHT }}
										>
											<Play aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-subtle)" />
											<span className="truncate text-sc-xs font-medium text-(--sc-text-muted)">
												{t("sessionTree.root")}
											</span>
										</div>
									) : (
										<SessionTreeNodeCard
											branching={branching}
											botSession={botSession}
											entry={node.entry}
											head={isHead(node.entry)}
											key={node.id}
											onAction={onNodeAction}
											ready={sidecarReady}
											selected={node.id === selectedId}
											x={pos.x}
											y={pos.y}
										/>
									);
								})}
							</div>
						)}
						<div
							className="absolute right-2 bottom-2 flex items-center gap-0.5 rounded-(--sc-radius-md) border border-(--sc-line) bg-(--sc-surface-popover) p-0.5 shadow-(--sc-shadow-sm)"
							onDoubleClick={e => e.stopPropagation()}
							onPointerDown={e => e.stopPropagation()}
						>
							<IconButton
								icon={<ZoomOut />}
								label={t("sessionTree.zoomOut")}
								onClick={() => zoomCenter(1 / 1.25)}
								size="sm"
							/>
							<span className="w-10 text-center text-sc-xs tabular-nums text-(--sc-text-muted)">
								{Math.round(transform.k * 100)}%
							</span>
							<IconButton
								icon={<ZoomIn />}
								label={t("sessionTree.zoomIn")}
								onClick={() => zoomCenter(1.25)}
								size="sm"
							/>
							<span aria-hidden className="mx-0.5 h-4 w-px bg-(--sc-line)" />
							<IconButton icon={<Maximize />} label={t("sessionTree.fitToView")} onClick={fitToView} size="sm" />
							<IconButton
								disabled={Object.keys(offsets).length === 0}
								icon={<RotateCcw />}
								label={t("sessionTree.resetLayout")}
								onClick={() => {
									dragOffsetsBySession.delete(sessionKey);
									setOffsets({});
									fitToView();
								}}
								size="sm"
							/>
						</div>
					</div>
				)}
				{canvasReady &&
					(selectedEntry && labelEdit?.id === selectedEntry.entryId ? (
						<div className="flex shrink-0 items-center gap-2 border-t border-(--sc-line) px-3 py-2">
							<Tag aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-subtle)" />
							<div className="min-w-0 flex-1">
								<Input
									aria-label={t("sessionTree.editLabel")}
									autoFocus={open}
									controlSize="sm"
									onChange={e => setLabelEdit(cur => cur && { ...cur, draft: e.target.value })}
									onKeyDown={e => {
										if (isImeKeyEvent(e)) return;
										if (e.key === "Enter" || e.key === "Escape") {
											e.preventDefault();
											if (e.key === "Enter") void commitLabelEdit();
											else setLabelEdit(null);
										}
									}}
									placeholder={t("sessionTree.labelPlaceholder")}
									value={labelEdit.draft}
								/>
							</div>
							<Button
								disabled={!sidecarReady}
								loading={savingLabel}
								onClick={() => void commitLabelEdit()}
								size="sm"
								disabledReason={unavailable}
								variant="secondary"
							>
								{t("common.save")}
							</Button>
							<Button disabled={savingLabel} onClick={() => setLabelEdit(null)} size="sm" variant="ghost">
								{t("common.cancel")}
							</Button>
						</div>
					) : selectedEntry ? (
						<div className="flex max-h-36 shrink-0 flex-col gap-2 overflow-y-auto border-t border-(--sc-line) px-3 py-2">
							<NodeMetaHeader entry={selectedEntry} head={isHead(selectedEntry)} variant="detail" />
							<p
								className={cx(
									"text-sc-sm whitespace-pre-wrap break-words",
									selectedEntry.textPreview ? "text-(--sc-text)" : "text-(--sc-text-subtle)",
								)}
							>
								{selectedEntry.textPreview || t("sessionTree.noText")}
							</p>
							<div className="flex flex-wrap gap-1.5">
								{!botSession && selectedEntry.role === "user" && (
									<Button
										disabled={!sidecarReady || branching !== null}
										icon={<GitBranch />}
										loading={branching === selectedEntry.entryId}
										onClick={() => void branchFrom(selectedEntry.entryId)}
										size="sm"
										disabledReason={unavailable}
										variant="secondary"
									>
										{t("sessionTree.branch")}
									</Button>
								)}
								<Button
									disabled={!sidecarReady || savingLabel}
									icon={<Tag />}
									onClick={() => startLabelEdit(selectedEntry.entryId)}
									size="sm"
									disabledReason={unavailable}
									variant="ghost"
								>
									{t("sessionTree.editLabel")}
								</Button>
							</div>
						</div>
					) : (
						<p className="flex shrink-0 items-center gap-1 border-t border-(--sc-line) px-3 py-1 text-sc-xs text-(--sc-text-muted)">
							<span className="min-w-0 truncate">{t("sessionTree.footerKeys")}</span>
							<SettingInfo text={`${t("sessionTree.footerTree")} ${t("sessionTree.footerHint")}`} />
						</p>
					))}
			</div>
		</Sheet>
	);
}
