import { CircleCheck } from "lucide-react";
import {
	type ReactNode,
	type RefObject,
	useContext,
	useEffect,
	useLayoutEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { agentDesktopCall, agentDesktopErrorCode, isAgentDesktopNoMatch } from "../../lib/agent-desktop-name";
import { basename, cx, dirname, durationBetween, resultDetails } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useNowTick } from "../../lib/now-tick";
import { selectDesktopSlotPosition, useDesktopSlotStore } from "../../stores/desktop-slot";
import { useSessionStore } from "../../stores/session";
import { useRuntimeTabId, useWorkspaceAccess } from "../../stores/session-runtime-context";
import { selectToolEntry, useToolsStore } from "../../stores/tools";
import { useUiStore } from "../../stores/ui";
import { BotCardsInRun, BotToolCard, botCardOf, isRunActivity, useCardHidden } from "../chat/bots/bot-card-kind";
import { useDisclosure } from "../chat/disclosure-store";
import { LivePreviewContext } from "../chat/live-preview-context";
import { stepIntent } from "../chat/work/work-steps";
import { Badge, Collapse, DisclosureButton } from "../common";
import { type DiffStats, toolDiffStats } from "./diff-stats";
import { PathLink } from "./media/PathLink";
import { ToolResultMedia } from "./media/ToolMedia";
import { DiagnosticsChip, type FileDiagnostics, resultDiagnostics } from "./renderers/Diagnostics";
import { GenericRenderer } from "./renderers/GenericRenderer";
import { ReadRenderer } from "./renderers/ReadRenderer";
import { type RunningIndicator, ToolStatusIcon } from "./ToolStatusIcon";
import { getToolHeader } from "./tool-header";
import { ToolBodyPlaceholder, useToolRegistry } from "./tool-loader";

export interface ToolRendererProps {
	args: Record<string, unknown>;
	result: unknown;
	isError?: boolean;
	isPartial?: boolean;
	partialResult?: unknown;
	/** Compact in-chat work surface; reuse the same parser and show its content immediately. */
	livePreview?: boolean;
	toolCallId?: string;
	/**
	 * The call ended without ever reporting a result (interrupted turn, dead
	 * process). Renderers must stop showing live text — the run is over, but
	 * no `result` arrives to replace it.
	 */
	interrupted?: boolean;
	/**
	 * The row this body opens under shows the call's target: its file, or its whole command. The body
	 * then starts with what the row did not say instead of repeating it.
	 */
	rowShowsTarget?: boolean;
}

export interface ToolCardProps {
	toolCallId: string;
	toolName: string;
	args: Record<string, unknown>;
	/** A parent activity indicator can own animation for a live tool group. */
	runningIndicator?: RunningIndicator;
	/** Lead the closed row with the call's intent (`stepIntent`); off under a row that already says it. */
	showIntent?: boolean;
	/** The thoughts just before this step, folded into its row: counted there, shown first when it opens. */
	thoughts?: StepThoughts;
}

export interface StepThoughts {
	count: number;
	body: ReactNode;
}

/** Collapse mounts this on open. Resolving the registry leaves the header and its target measurements alone. */
function ToolBody({ toolName, ...props }: ToolRendererProps & { toolName: string }) {
	// A grouped read opens its individual file rows together. Show their own results in that same commit.
	const registry = useToolRegistry(toolName !== "read");
	const Renderer =
		toolName === "read" ? ReadRenderer : (registry?.getToolRenderer(toolName, props.args) ?? ToolBodyPlaceholder);
	return <Renderer {...props} />;
}

function shellExitCode(details: Record<string, unknown> | undefined): unknown {
	if (details?.exitCode !== undefined) return details.exitCode;
	const cells = details?.cells;
	if (!Array.isArray(cells) || cells.length !== 1) return undefined;
	const [cell] = cells;
	return cell && typeof cell === "object" ? (cell as { exitCode?: unknown }).exitCode : undefined;
}

/** Tools whose results report a command's exit code (`details.exitCode`). */
const COMMAND_TOOLS: Record<string, true> = { bash: true, eval: true, python: true };

/** File-changing tools whose results carry stock's LSP `diagnostics`. */
const DIAGNOSTIC_TOOLS: Record<string, true> = { edit: true, write: true, apply_patch: true };

export { type RunningIndicator, ToolStatusIcon } from "./ToolStatusIcon";

/**
 * Row chrome shared by every work step (tool rows, grouped reads) so they read as one aligned list: Orca's tool line
 * (`NativeChatToolLine.tsx`, MIT, see THIRD_PARTY_NOTICES.txt). No fill on hover; the faint words brighten instead.
 */
export const TOOL_ROW_CLASS =
	"omp-tool-header group/tool-line flex min-h-6.5 w-full min-w-0 items-center gap-2 rounded-(--sc-radius-md) text-start text-sc-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-(--sc-focus-ring) focus-visible:ring-inset";

/** From this many rows an open list in a work card scrolls inside the card instead of pushing the transcript away. */
export const SCROLL_ROWS = 10;

/** A step row's own words (its intent or the tool's name): faint, brightening while the row is hovered. */
export const ROW_VERB_CLASS =
	"text-(--sc-text-subtle) transition-colors duration-(--sc-duration-fast) group-hover/tool-line:text-(--sc-text)";

/**
 * Under an intent, the target is the row's muted second part: it starts from no width and takes only the room
 * the intent leaves, so a narrow row clips the target first and the intent last. A target squeezed to a sliver
 * ("g.", ":") is not drawn (`useSliverGuard`); it keeps its slot, so hiding it moves nothing, and stays read aloud.
 */
export const AFTER_INTENT_CLASS = "basis-0 grow text-(--sc-text) data-sliver:opacity-0";

/** Below this a clipped target says nothing: about four characters of the row's monospace text. */
const TARGET_MIN_PX = 32;

/** A step row's target: its file, command or pattern, else the tool's name after the intent; never the slot wait. */
const ROW_TARGET = ".omp-tool-summary:not([data-desktop-slot-waiting]), .omp-tool-kind";

let sliverObserver: ResizeObserver | undefined;

function readSliver(summary: Element): boolean {
	return summary.clientWidth < TARGET_MIN_PX && summary.scrollWidth > summary.clientWidth;
}

/**
 * Marks a step row's target `data-sliver` while the row leaves it too little room to say anything. One observer for
 * every row, watching the target's own box (its room shrinks when the intent, the state or the time beside it grows,
 * though the row keeps its width), and only a DOM attribute: a 165-step card re-renders nothing when its rows are
 * measured. `text` is what the target shows: a new text is observed afresh, which measures it again.
 */
export function useSliverGuard(row: RefObject<HTMLElement | null>, text: string): void {
	useEffect(() => {
		const summary = text ? row.current?.querySelector(ROW_TARGET) : null;
		if (!summary || typeof ResizeObserver === "undefined") return;
		sliverObserver ??= new ResizeObserver(entries => {
			// Batch all geometry reads before mutating attributes to prevent read-write layout thrashing
			// across dozens of tool rows during a window resize.
			const updates: Array<[Element, boolean]> = [];
			for (const { target } of entries) {
				const sliver = readSliver(target);
				if (target.hasAttribute("data-sliver") !== sliver) updates.push([target, sliver]);
			}
			for (const [target, sliver] of updates) target.toggleAttribute("data-sliver", sliver);
		});
		sliverObserver.observe(summary);
		return () => sliverObserver?.unobserve(summary);
	}, [row, text]);
}

/** File target: the name as a crisp mono chip, its folder muted — the whole path in the tooltip. */
export function ToolPathTarget({
	path,
	moreFiles,
	suffix,
	afterIntent,
}: {
	path: string;
	moreFiles?: number;
	suffix?: string;
	afterIntent?: boolean;
}) {
	const folder = dirname(path);
	const more = moreFiles ? ` +${moreFiles}` : "";
	return (
		<span
			className={cx("omp-tool-summary min-w-0 truncate font-mono", afterIntent && AFTER_INTENT_CLASS)}
			title={`${path}${suffix ?? ""}${more}`}
		>
			<span className={cx("omp-tool-path-name", afterIntent ? undefined : "text-(--sc-text)")}>
				{basename(path)}
				{suffix}
			</span>
			{folder && folder !== "." ? <span className="ms-1.5 text-(--sc-text-subtle)">{folder}</span> : null}
			{more ? <span className="ms-1.5 text-(--sc-text-muted)">{more.trim()}</span> : null}
		</span>
	);
}

/**
 * The file an opened body names: its path as a link, or, when the row above already shows that path, only an
 * "Open file" link (the file's name read aloud with it, the whole path in its tooltip) and the line it starts at,
 * so opening the file stays one click without saying the path twice.
 */
export function BodyPathLink({
	path,
	openPath = path,
	rowShowsTarget,
	suffix,
}: {
	path: string;
	openPath?: string;
	rowShowsTarget?: boolean;
	suffix?: string;
}) {
	const t = useT();
	if (!useWorkspaceAccess() || !rowShowsTarget) {
		return (
			<PathLink path={openPath} className="truncate">
				<ToolPathTarget path={path} suffix={suffix} />
			</PathLink>
		);
	}
	return (
		<>
			<PathLink path={openPath} className="omp-tool-open-file shrink-0 font-sans text-sc-xs text-(--sc-text-muted)">
				{t("tools.path.open")}
				<span className="sr-only"> {basename(path)}</span>
			</PathLink>
			{suffix ? <span className="shrink-0 font-mono text-sc-xs text-(--sc-text-subtle)">{suffix}</span> : null}
		</>
	);
}

/** How many thoughts a step row folded in. */
export function ThoughtCount({ count }: { count: number }) {
	const t = useT();
	return (
		<span className="omp-step-thoughts shrink-0 text-sc-xs tabular-nums text-(--sc-text-subtle)">
			{t("chat.work.thoughts", { count })}
		</span>
	);
}

/** Right-side status label shared by step rows (failed pill, no-match/interrupted label, or sr-only running/done). */
export function ToolRowStateBadge({
	state,
	noMatch,
}: {
	state: "running" | "error" | "aborted" | "done";
	noMatch?: boolean;
}) {
	const t = useT();
	if (state === "error") {
		return (
			<span className="omp-tool-state shrink-0 rounded-(--sc-radius-xs) bg-(--sc-danger-soft) px-1.5 py-0.5 text-sc-2xs font-medium text-(--sc-danger-on-soft)">
				{t("tools.status.failed")}
			</span>
		);
	}
	if (noMatch) {
		return (
			<span className="omp-tool-state shrink-0 text-sc-xs text-(--sc-text-muted)">
				{t("tools.agentDesktop.noMatch")}
			</span>
		);
	}
	if (state === "aborted") {
		return (
			<span className="omp-tool-state shrink-0 text-sc-xs text-(--sc-text-muted)">
				{t("tools.status.interrupted")}
			</span>
		);
	}
	return <span className="sr-only">{t(state === "running" ? "tools.status.running" : "tools.status.done")}</span>;
}

/** `+N −M` on a collapsed file-changing row; numbers carry the meaning, color only reinforces it. */
export function DiffStatChip({ stats }: { stats: DiffStats }) {
	const t = useT();
	return (
		<span className="omp-tool-diffstat flex shrink-0 items-center gap-1 font-mono text-sc-xs tabular-nums">
			<span aria-hidden className="text-(--sc-success)">
				+{stats.added}
			</span>
			<span aria-hidden className="text-(--sc-danger)">
				−{stats.removed}
			</span>
			<span className="sr-only">{t("tools.diffStat", { added: stats.added, removed: stats.removed })}</span>
		</span>
	);
}

/**
 * One work step: status or kind icon, then what the agent meant to do (its intent) with the target
 * (file name first, command, pattern) as the muted second part, or, for a call that states no intent,
 * the tool's label and the target; diff stat, folded thoughts, duration, expand/collapse. The body comes
 * from the tool registry; the tool_result arrives via the tools store keyed by toolCallId.
 */
export function ToolCard({
	toolCallId,
	toolName,
	args,
	runningIndicator = "spinner",
	showIntent = true,
	thoughts,
}: ToolCardProps) {
	const t = useT();
	const entry = useToolsStore(s => selectToolEntry(s, toolCallId));
	const expandAll = useUiStore(s => s.toolsExpandAll);
	// A running `eval` of a session queued for the desktop slot is not running yet: it waits for its turn.
	const tabId = useRuntimeTabId();
	const slotPosition = useDesktopSlotStore(s =>
		toolName === "eval" && entry?.status === "running" ? selectDesktopSlotPosition(s, tabId) : null,
	);
	// Kept by the call's id (chat/disclosure-store.ts), so a row the virtual list remounts comes back as the reader left it;
	// a ⌃O expand/collapse-all is a new generation every row follows again.
	const { open: expanded, setOpen: setExpanded } = useDisclosure(toolCallId, expandAll.expanded, expandAll);
	// Whether the row shows its target whole, measured while the body is open (the row narrows with the window, a
	// split or the side panel), so the body repeats only what the row cannot show.
	const [targetShown, setTargetShown] = useState(false);
	const rowRef = useRef<HTMLButtonElement>(null);
	// Only an open body shows streaming output, so a collapsed card ignores it.
	const partialResult = useToolsStore(s => (expanded ? s.partialResults.get(toolCallId) : undefined));

	const entryStatus = entry?.status ?? "running";
	// "pending" (args still streaming) is a live sub-state: spinner, not a check.
	const status = entryStatus === "pending" ? "running" : entryStatus;
	const isError = Boolean(entry?.isError);
	// An agent-desktop look that matched nothing answered: its row says so, as a search with no hits does, never Failed.
	const desktopCall = status === "error" || isError ? agentDesktopCall(toolName, args) : undefined;
	const noMatch =
		desktopCall !== undefined && isAgentDesktopNoMatch(desktopCall, agentDesktopErrorCode(entry?.result));
	const failed = (status === "error" || isError) && !noMatch;
	const isPartial = status === "running";
	const isAborted = status === "aborted";
	const now = useNowTick(isPartial);
	const duration = entry ? durationBetween(entry.startTime, isPartial ? now : entry.endTime) : null;
	const cwd = useSessionStore(s => s.cwd);
	const header = getToolHeader(toolName, args, cwd);
	// While args stream in, `args` is still {} — surface the raw partial JSON
	// (truncated) so a long bash/edit call doesn't sit as an empty row until
	// message_end.
	const streamingSummary =
		!header.learning && entry?.status === "pending" && typeof entry.streamingArgs === "string"
			? entry.streamingArgs.slice(0, 160)
			: undefined;
	const KindIcon = header.icon;
	const result = entry?.result;
	const intent = showIntent && !header.learning ? stepIntent({ intent: entry?.intent, arguments: args }) : undefined;
	// A target that only restates the intent (a wait's `i`, cut to its first line or 160 characters) is said once.
	const targetCore = header.target.replace(/…$/, "").toLocaleLowerCase();
	const restates =
		intent !== undefined &&
		targetCore !== "" &&
		(intent.toLocaleLowerCase() === targetCore ||
			((header.target.endsWith("…") || intent.includes("\n")) && intent.toLocaleLowerCase().startsWith(targetCore)));
	const target = restates ? "" : header.target;
	const label = header.labelKey ? t(header.labelKey, header.labelParams) : header.tool;
	// With no other target the tool's label follows the intent on the row; otherwise a screen reader hears it first.
	const labelAfterIntent = intent !== undefined && !header.path && !target && !streamingSummary;
	// An MCP server's tool (agent-desktop's included) or a device is named on the row whatever its target: the intent
	// cannot say which one ran.
	const namedTool =
		intent !== undefined &&
		!labelAfterIntent &&
		(header.labelKey === "tools.label.mcpTool" ||
			header.labelKey === "tools.label.agentDesktop" ||
			header.tool !== toolName);
	// The text the row's target shows: a change measures it again even when its box keeps its size.
	const targetText = header.path ?? (target || streamingSummary || (labelAfterIntent ? label : ""));
	useSliverGuard(rowRef, targetText);
	useLayoutEffect(() => {
		const summary = targetText ? rowRef.current?.querySelector<HTMLElement>(ROW_TARGET) : null;
		if (!expanded) return;
		const measure = () =>
			setTargetShown(
				summary != null &&
					summary.clientWidth > 0 &&
					summary.scrollWidth <= summary.clientWidth &&
					!summary.textContent?.endsWith("…"),
			);
		measure();
		if (!summary || typeof ResizeObserver === "undefined") return;
		// The target's own box: it narrows when the window, a split or the side panel narrows the row, and when the
		// intent, the state or the time beside it takes more of a row already at its widest.
		const observer = new ResizeObserver(measure);
		observer.observe(summary);
		return () => observer.disconnect();
	}, [expanded, targetText]);
	// A shell call's exit code once it ended: stock bash reports it in its details, eval per cell (`details.cells[i]`).
	// A lone cell's is the row's; several cells each show their own in the body.
	const reportedExit = isPartial ? undefined : shellExitCode(resultDetails(result));
	const exitCode =
		COMMAND_TOOLS[toolName] && typeof reportedExit === "number" && Number.isSafeInteger(reportedExit)
			? reportedExit
			: undefined;
	const diffStats = useMemo(
		() => (isAborted ? null : toolDiffStats(toolName, args, result, failed)),
		[toolName, args, result, failed, isAborted],
	);
	// Stock's head chip for LSP diagnostics after a file change (`2 diagnostics`).
	const diagnostics = useMemo(
		(): FileDiagnostics[] =>
			DIAGNOSTIC_TOOLS[toolName] && !failed && result != null ? resultDiagnostics(resultDetails(result)) : [],
		[toolName, result, failed],
	);
	// Keep the live preview single-line. In the full timeline an item link sits beside the
	// disclosure, so opening the item never toggles the tool's result or its thoughts.
	const inRun = useContext(BotCardsInRun);
	const preview = useContext(LivePreviewContext);
	const botCard = useWorkspaceAccess() ? botCardOf(toolName, args) : null;
	const hidden = useCardHidden(botCard);
	const card =
		botCard && !isPartial && !isAborted && (!failed || botCard === "botRequests") ? (
			<BotToolCard args={args} failed={failed} kind={botCard} result={result} toolName={toolName} />
		) : null;
	if (!inRun && card) return hidden ? null : card;
	const activity = !hidden && !preview && isRunActivity(botCard, args) ? card : null;

	const state = failed ? "error" : isAborted ? "aborted" : status === "running" ? "running" : "done";
	const statusIcon = (
		<ToolStatusIcon
			kindIcon={inRun ? <CircleCheck /> : <KindIcon />}
			runningIndicator={runningIndicator}
			state={state}
		/>
	);
	return (
		<div
			className={cx("omp-tool-card min-w-0", activity && "grid grid-cols-[auto_minmax(0,1fr)_auto] items-start")}
			data-tool-call-id={toolCallId}
			data-tool-status={status}
			data-tool-error={isError ? "true" : undefined}
		>
			{activity && (
				<>
					<div className="flex min-h-8 items-center ps-2">{statusIcon}</div>
					<div className="min-w-0">{activity}</div>
				</>
			)}
			<DisclosureButton
				chevron="end"
				chevronClassName="omp-tool-chevron size-3.5 text-(--sc-text-subtle)"
				className={TOOL_ROW_CLASS}
				onToggle={() => setExpanded(!expanded)}
				open={expanded}
				ref={rowRef}
			>
				{!activity && statusIcon}
				{/* Keep status on the timeline and the tool with its target. Metadata stays outside the action. */}
				<span className={activity ? "sr-only" : inRun ? "omp-tool-action" : "contents"}>
					{inRun ? <KindIcon aria-hidden className="size-(--sc-icon-sm) shrink-0" /> : null}
					{inRun && header.labelKey === "tools.label.mcpTool" && (
						<Badge size="xs" variant="info">
							{t("activeTools.source.mcp")}
						</Badge>
					)}
					{intent && !labelAfterIntent && !namedTool ? <span className="sr-only">{`${label}, `}</span> : null}
					<span
						className={cx(
							intent
								? "omp-tool-intent min-w-0 truncate"
								: // A tool's name is the row's verb: it keeps its width beside a target, but a name that is itself
									// long (an MCP tool, a name carrying a path) clips instead of pushing the row past the pane.
									cx("omp-tool-name min-w-0 truncate", targetText && "max-w-[60%] shrink-0"),
							failed ? "text-(--sc-danger)" : inRun ? "font-medium text-(--sc-text)" : ROW_VERB_CLASS,
						)}
						title={intent ?? label}
					>
						{intent ?? label}
					</span>
					{slotPosition !== null && !failed ? (
						<span
							className="omp-tool-summary min-w-0 truncate text-(--sc-text-muted)"
							data-desktop-slot-waiting={slotPosition}
						>
							{t("desktopSlot.waiting", { position: slotPosition })}
						</span>
					) : null}
					{namedTool ? (
						<span
							className="omp-tool-named min-w-0 max-w-[45%] shrink-0 truncate text-(--sc-text-muted)"
							title={label}
						>
							{label}
						</span>
					) : null}
					{header.path ? (
						<ToolPathTarget afterIntent={!!intent} moreFiles={header.moreFiles} path={header.path} />
					) : target ? (
						<span
							className={cx(
								"omp-tool-summary min-w-0 truncate font-mono",
								intent ? AFTER_INTENT_CLASS : "text-(--sc-text)",
							)}
							title={target}
						>
							{target}
						</span>
					) : streamingSummary ? (
						<span className="omp-tool-summary min-w-0 truncate font-mono text-(--sc-text-subtle)">
							{streamingSummary}…
						</span>
					) : labelAfterIntent ? (
						// No other target: the tool that ran (an MCP server's tool, a device) stays named after the intent.
						<span className={cx("omp-tool-kind min-w-0 truncate", AFTER_INTENT_CLASS)} title={label}>
							{label}
						</span>
					) : null}
				</span>
				<span className="omp-tool-meta ms-auto flex shrink-0 items-center gap-1.5 ps-2">
					{diffStats && (diffStats.added > 0 || diffStats.removed > 0) ? <DiffStatChip stats={diffStats} /> : null}
					<DiagnosticsChip files={diagnostics} />
					<ToolRowStateBadge noMatch={noMatch} state={state} />
					{exitCode !== undefined ? (
						// Orca's command metadata (`NativeChatCommandMetadata`): the exit code beside the time, red when non-zero.
						<span
							className={cx(
								"omp-tool-exit shrink-0 text-sc-xs tabular-nums",
								exitCode === 0 ? "text-(--sc-text-subtle)" : "text-(--sc-danger)",
							)}
							data-exit-code={exitCode}
						>
							{t("tools.exitCode", { code: exitCode })}
						</span>
					) : null}
					{thoughts ? <ThoughtCount count={thoughts.count} /> : null}
					{duration && (
						<span className="omp-tool-duration shrink-0 text-sc-xs tabular-nums text-(--sc-text-subtle)">
							{duration}
						</span>
					)}
				</span>
			</DisclosureButton>
			<Collapse className="flow-root col-span-full" open={expanded}>
				<div className="omp-tool-body">
					{thoughts?.body}
					{/* A specialized renderer would claim "no matches" for a call that never
					 * returned, so an output-less abort shows only what was asked for. */}
					{isAborted && entry?.result == null && partialResult == null ? (
						<GenericRenderer args={args} result={null} interrupted />
					) : (
						<>
							<ToolBody
								toolName={toolName}
								args={args}
								result={entry?.result}
								toolCallId={toolCallId}
								isError={isError}
								isPartial={isPartial}
								partialResult={partialResult}
								interrupted={isAborted}
								rowShowsTarget={targetShown && !header.learning}
							/>
							{!isError && !isPartial && entry?.result != null ? (
								<ToolResultMedia args={args} result={entry.result} toolName={toolName} />
							) : null}
						</>
					)}
				</div>
			</Collapse>
		</div>
	);
}
