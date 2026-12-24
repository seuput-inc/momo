import { BookOpen, ListChecks } from "lucide-react";
import { memo, type ReactNode, useContext, useEffect, useMemo, useRef, useState } from "react";
import type { AgentMessage, ReadGroupTarget } from "../../../../shared/rpc-types";
import { APPROVAL_TITLE_PREFIX } from "../../../../shared/tool-approval";
import { useListMotion } from "../../../hooks/use-list-motion";
import { useDisplayPreference } from "../../../lib/display-preferences";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { isRenderableMessageText } from "../../../lib/messages";
import { awaitedInput, isApprovalRequest, useExtensionUiStore } from "../../../stores/extension-ui";
import { useMessagesStore } from "../../../stores/messages";
import { selectToolEntry, type ToolEntry, useToolsStore } from "../../../stores/tools";
import { Badge, Collapse, DisclosureButton } from "../../common";
import { ReadGroupCard } from "../../tools/renderers/ReadGroupCard";
import {
	ROW_VERB_CLASS,
	SCROLL_ROWS,
	type StepThoughts,
	ThoughtCount,
	TOOL_ROW_CLASS,
	ToolCard,
	ToolStatusIcon,
} from "../../tools/ToolCard";
import { LivePreviewContext, useStageCall, WorkProgress } from "../LiveStepPeek";
import { MessageBubble } from "../MessageBubble";
import { ReasoningRow, reasoningDisclosureKey } from "../reasoning/ReasoningRow";
import { UsageRow } from "../UsageRow";
import { type StepReveal, StepRevealContext } from "./reveal-step";
import { groupSteps, itemCallKeys, type StepGroup, type StepItem, type StepRow } from "./work-steps";

/** Messages an open card mounts per task (about 7 ms of render, style and layout). */
const MOUNT_SLICE = 60;

/**
 * How many of `total` rows are mounted: a big card's rows arrive a slice per task after the click's
 * frame (all 490 messages of a 245-step card in one commit made a 60 ms frame), and rows that come
 * later mount as they arrive.
 */
function useMountedCount(total: number, preview: boolean): number {
	const [limit, setLimit] = useState(() =>
		!preview && total <= MOUNT_SLICE ? Number.POSITIVE_INFINITY : MOUNT_SLICE,
	);
	useEffect(() => {
		if (preview) {
			setLimit(MOUNT_SLICE);
			return;
		}
		if (limit >= total) {
			if (limit !== Number.POSITIVE_INFINITY) setLimit(Number.POSITIVE_INFINITY);
			return;
		}
		const timer = setTimeout(() => setLimit(value => value + MOUNT_SLICE), 0);
		return () => clearTimeout(timer);
	}, [limit, total, preview]);
	return preview ? total : Math.min(limit, total);
}

/** One tool row in the frame a message's own tool row sits in. */
function StepFrame({ children }: { children: ReactNode }) {
	return (
		<div className="omp-assistant-turn--compact group relative flex px-6 py-1.5" data-step-row="">
			<div className="omp-transcript-content min-w-0">{children}</div>
		</div>
	);
}

/**
 * The thoughts folded into a step's row, as they read when it opens: each thinking block its own Thought line.
 * With thinking hidden (`hideThinkingBlock`) the row neither counts them nor opens to them.
 */
function useStepThoughts(messages: readonly AgentMessage[] | undefined): StepThoughts | undefined {
	const hidden = useDisplayPreference("hideThinkingBlock");
	if (hidden || !messages?.length) return undefined;
	const count = messages
		.flatMap(message => (Array.isArray(message.content) ? message.content : []))
		.filter(block => block.type === "thinking" && isRenderableMessageText(block.thinking)).length;
	if (count === 0) return undefined;
	return {
		count,
		body: (
			<div className="omp-step-thoughts-body">
				{messages.map((message, index) => {
					let thoughts = 0;
					return (
						<div key={index}>
							{(Array.isArray(message.content) ? message.content : []).map((block, blockIndex) =>
								block.type === "thinking" && isRenderableMessageText(block.thinking) ? (
									<ReasoningRow
										disclosureKey={reasoningDisclosureKey(message.timestamp, thoughts++)}
										key={blockIndex}
										text={block.thinking}
									/>
								) : null,
							)}
							{message.usage ? <UsageRow message={message} /> : null}
						</div>
					);
				})}
			</div>
		),
	};
}

/**
 * One step. Inside an intent group the group's row already says the intent, so its calls do not repeat it. `hidden`
 * is the call the live stage shows running: a read group leaves it out until it ends.
 */
const StepItemView = memo(function StepItemView({
	item,
	inGroup = false,
	hidden = null,
}: {
	item: StepItem;
	inGroup?: boolean;
	hidden?: string | null;
}) {
	const thoughts = useStepThoughts(item.kind === "message" ? undefined : item.thoughts);
	switch (item.kind) {
		case "message":
			return <MessageBubble compact message={item.message} runningIndicator="dot" />;
		case "call":
			return (
				<StepFrame>
					<ToolCard
						args={item.call.arguments}
						runningIndicator="dot"
						showIntent={!inGroup}
						thoughts={thoughts}
						toolCallId={item.key}
						toolName={item.call.name}
					/>
					{item.usage ? <UsageRow message={item.usage} /> : null}
				</StepFrame>
			);
		case "reads":
			return <ReadsRow hidden={hidden} inGroup={inGroup} item={item} thoughts={thoughts} />;
	}
});

/** How the calls under a line stand: one word each, joined, so only a change re-renders the line. */
function useStepOutcomes(keys: readonly string[]): string {
	return useToolsStore(state =>
		keys
			.map(key => {
				const entry = selectToolEntry(state, key);
				if (entry?.status === "pending" || entry?.status === "running") return "running";
				if (entry?.status === "aborted") return "interrupted";
				return entry?.status === "error" || entry?.isError ? "failed" : "done";
			})
			.join("|"),
	);
}

/** What makes a line open by itself: one of its calls failed, or a finding asked for one of them. */
function useOpensItself(keys: readonly string[], outcomes: string): boolean | StepReveal {
	const reveal = useContext(StepRevealContext);
	return (reveal !== null && keys.includes(reveal.key) ? reveal : null) ?? outcomes.includes("failed");
}

/** Folded reads: the transcript's read-group card, opened by a failed read. */
function ReadsRow({
	item,
	inGroup,
	thoughts,
	hidden,
}: {
	item: Extract<StepItem, { kind: "reads" }>;
	inGroup: boolean;
	thoughts: StepThoughts | undefined;
	hidden: string | null;
}) {
	const keys = useMemo(() => item.entries.map(entry => entry.toolKey), [item.entries]);
	const opens = useOpensItself(keys, useStepOutcomes(keys));
	const entries = useMemo(() => item.entries.filter(entry => entry.toolKey !== hidden), [item.entries, hidden]);
	return (
		<ReadGroupCard
			entries={entries}
			forceOpen={opens}
			inset
			intent={item.intent}
			runningIndicator="dot"
			showIntent={!inGroup}
			thoughts={thoughts}
			usage={item.usage}
		/>
	);
}

/**
 * Calls of one intent under one line. A group holding a failed step opens by itself (and again when a
 * finding asks for one of its steps); the rest stay one line, whose count and mark say what is inside.
 */
const IntentGroup = memo(function IntentGroup({ group, hidden = null }: { group: StepGroup; hidden?: string | null }) {
	const t = useT();
	const outcomes = useStepOutcomes(group.callKeys);
	const failed = outcomes.includes("failed");
	const running = outcomes.includes("running");
	const opens = useOpensItself(group.callKeys, outcomes);
	const [open, setOpen] = useState(opens !== false);
	// A failure appearing or a new reveal opens it; closing it by hand holds until one of them changes.
	useEffect(() => {
		if (opens) setOpen(true);
	}, [opens]);
	const state = running ? "running" : failed ? "error" : outcomes.includes("interrupted") ? "aborted" : "done";
	const thoughts = useStepThoughts(group.thoughts);
	return (
		<div className="omp-step-group" data-step-group="" data-open={open} data-state={state}>
			<DisclosureButton
				chevron="end"
				chevronClassName="size-(--sc-icon-sm) text-(--sc-text-subtle)"
				className={cx("omp-step-group-header", TOOL_ROW_CLASS)}
				inline
				onToggle={() => setOpen(value => !value)}
				open={open}
			>
				<ToolStatusIcon kindIcon={<ListChecks />} runningIndicator="dot" state={state} />
				<span
					className={cx("omp-step-group-label min-w-0 truncate", failed ? "text-(--sc-danger)" : ROW_VERB_CLASS)}
					title={group.label}
				>
					{group.label}
				</span>
				<span className="shrink-0 text-sc-xs tabular-nums text-(--sc-text-subtle)">
					{t("chat.work.group.steps", { count: group.callKeys.length })}
				</span>
				{failed ? (
					<span className="shrink-0 text-sc-xs font-medium text-(--sc-danger)">{t("tools.status.failed")}</span>
				) : state === "aborted" ? (
					<span className="shrink-0 text-sc-xs text-(--sc-text-muted)">{t("tools.status.interrupted")}</span>
				) : state === "running" ? (
					<span className="sr-only">{t("tools.status.running")}</span>
				) : (
					<span className="sr-only">{t("tools.status.done")}</span>
				)}
				{thoughts ? <ThoughtCount count={thoughts.count} /> : null}
			</DisclosureButton>
			<Collapse className="flow-root" open={open}>
				<div
					className="omp-step-group-body omp-step-scroll"
					data-scroll={group.items.length >= SCROLL_ROWS || undefined}
				>
					{thoughts ? <StepFrame>{thoughts.body}</StepFrame> : null}
					{group.items.map(item =>
						item.key === hidden ? null : <StepItemView hidden={hidden} inGroup item={item} key={item.key} />,
					)}
				</div>
			</Collapse>
		</div>
	);
});

/**
 * Batch starts for a list that was ever append-only: no row is grouped across one, so a row a person saw keeps its
 * shape, also after the run ends. `null` for a list that never was.
 */
function useShownCuts(count: number, appendOnly: boolean): readonly number[] | null {
	const shown = useRef<{ cuts: readonly number[]; seen: number } | null>(null);
	if (appendOnly && !shown.current) shown.current = { cuts: [], seen: 0 };
	const state = shown.current;
	if (!state) return null;
	if (count < state.seen) state.cuts = state.cuts.filter(cut => cut < count);
	else if (count > state.seen && state.seen > (state.cuts.at(-1) ?? 0)) state.cuts = [...state.cuts, state.seen];
	state.seen = count;
	return state.cuts;
}

interface Batch {
	timeline: boolean;
	messages: readonly AgentMessage[];
	readTargets: ReadonlyMap<string, ReadGroupTarget | null> | undefined;
	rows: StepRow[];
}

/**
 * The rows of every batch. A batch whose messages are the very same objects keeps its row objects, so a new message
 * re-renders only the batch it joined. Read metadata arriving later regroups a batch only in a list that was never
 * append-only: in one that was, the rows were seen as they are.
 */
function useBatchRows(
	messages: readonly AgentMessage[],
	cuts: readonly number[] | null,
	timeline: boolean,
	readTargets: ReadonlyMap<string, ReadGroupTarget | null> | undefined,
): StepRow[] {
	const cache = useRef<Map<number, Batch>>(new Map());
	return useMemo(() => {
		const starts = [0, ...(cuts ?? [])];
		const next = new Map<number, Batch>();
		const rows = starts.flatMap((start, index) => {
			const slice = messages.slice(start, starts[index + 1] ?? messages.length);
			const kept = cache.current.get(start);
			const batch =
				kept &&
				kept.timeline === timeline &&
				(cuts !== null || kept.readTargets === readTargets) &&
				kept.messages.length === slice.length &&
				kept.messages.every((message, at) => message === slice[at])
					? kept
					: { messages: slice, timeline, readTargets, rows: groupSteps(slice, readTargets, timeline) };
			next.set(start, batch);
			return batch.rows;
		});
		cache.current = next;
		return rows;
	}, [messages, cuts, readTargets, timeline]);
}

export type LiveCard = { id: string; name: string; args: Record<string, unknown> };

// Count whole grouped rows, including the streaming tail. One more row is cut in half above them, so a reader
// sees that the run has more steps than the preview.
const PREVIEW_ROWS = 3;

const rowCallKeys = (row: StepRow) => (row.kind === "intent" ? row.callKeys : itemCallKeys(row));

/**
 * The call an approval asks about, among a preview's saved and arriving calls. The request carries no call id, only
 * the title "Allow tool: <name>" with what it allows on the lines below. A call of that tool whose own argument stands
 * there is surest, then the first queued call of that tool, then the first running one (omp asks once a call has
 * started). Some backends name the tool otherwise than its call, so an argument counts by itself too. A queued call of
 * another tool is the last guess. Of several arguments that stand there the longest counts: a whole line before the
 * part after its label, a whole command before one of its lines.
 */
function askedCall(title: string, keys: readonly string[], live: ReadonlyMap<string, ToolEntry>): string | undefined {
	const [head = "", ...details] = title.split("\n");
	const tool = head.slice(APPROVAL_TITLE_PREFIX.length).trim().toLowerCase();
	// The text from each line on, also without the label that may start it ("Command: "). A later ": " is the value's own.
	const said = details.flatMap((_, line) => {
		const text = `${details.slice(line).join("\n")}\n`;
		return [text, text.replace(/^[^\s:]+: /, "")];
	});
	let asked: string | undefined;
	let best = 0;
	let longest = 0;
	for (const key of keys) {
		const entry = live.get(key);
		if (entry?.status !== "pending" && entry?.status !== "running") continue;
		const queued = entry.status === "pending";
		const named = entry.toolName.toLowerCase() === tool;
		let stated = 0;
		// A call still arriving, or one from another backend, may carry no arguments yet.
		for (const value of entry.args && typeof entry.args === "object" ? Object.values(entry.args) : []) {
			const words = typeof value === "string" ? value.trim() : "";
			if (words.length > stated && said.some(text => text.startsWith(`${words}\n`))) stated = words.length;
		}
		const rank = named ? (stated ? 5 : queued ? 4 : 3) : stated ? 2 : queued ? 1 : 0;
		if (rank > best || (rank === best && stated > longest)) {
			best = rank;
			longest = stated;
			asked = key;
		}
	}
	return asked;
}

/** Keep running rows (including grouped calls) first, then fill with recent results.
 * Select by priority but render in the original order. Streaming cards already have their slots.
 * `limit` includes the cut row. When the rows fill it, the one that matters least leads, whatever its place in the
 * run. `asked` is the call an approval holds (`askedCall`): its row, `waiting`, always gets a slot, never the cut one. */
function previewRows(
	grouped: StepRow[],
	live: ReadonlyMap<string, ToolEntry>,
	asked: string | undefined,
	limit: number,
	streaming: number,
	showIdle: boolean,
) {
	const active: number[] = [];
	const finished: number[] = [];
	let pending: number | undefined;
	let waiting: number | undefined;
	for (const [index, row] of grouped.entries()) {
		if (row.kind === "message" && row.thinkingOnly) continue;
		if (!live.size) {
			finished.push(index);
			continue;
		}
		const keys = rowCallKeys(row);
		let running = false;
		let queued = 0;
		for (const key of keys) {
			const status = live.get(key)?.status;
			if (status === "running") running = true;
			if (status === "pending") queued++;
		}
		if (queued) pending ??= index;
		if (asked !== undefined && keys.includes(asked)) waiting = index;
		else if (running) active.push(index);
		else if (!queued || queued < keys.length) finished.push(index);
	}
	// An approval can block the next call even while other tools run, in the same row too, so its row is the last to give
	// up its slot.
	if (waiting !== undefined) active.push(waiting);
	// Before tool_execution_start, keep the first queued call even after a message or error.
	else if (pending !== undefined && !active.length && !streaming) active.push(pending);
	// An idle gap takes one slot even before the model sends reasoning text.
	const between = showIdle && !streaming && !active.length;
	const slots = Math.max(limit - streaming - Number(between), Number(waiting !== undefined));
	if (slots < 1) return { rows: [], between };
	const selected = new Set(active.slice(-slots));
	let least = selected.values().next().value;
	for (let i = finished.length - 1; i >= 0 && selected.size < slots; i--) {
		least = finished[i]!;
		selected.add(least);
	}
	const order = [...selected].sort((a, b) => a - b);
	if (least !== undefined && order.length === slots) order.unshift(...order.splice(order.indexOf(least), 1));
	return {
		rows: order.map(index => grouped[index]!),
		between,
		waiting: waiting === undefined ? undefined : grouped[waiting]?.key,
	};
}

/**
 * A card's steps, grouped by intent (`groupSteps`). The call the live stage shows running is left off the end, so it
 * is not said twice, unless it is the only step; it joins the list where it stands once it ends. Memoized: a running
 * card re-renders on every streamed token, and its rows have nothing new to show.
 */
export const StepGroups = memo(function StepGroups({
	messages,
	appendOnly = false,
	timeline = false,
	preview: folded = false,
	liveCards = [],
	liveThinking = false,
	quietUsage,
	routedSkills = [],
}: {
	messages: readonly AgentMessage[];
	/** A running card: rows already shown never regroup, later calls only add rows after them. */
	appendOnly?: boolean;
	timeline?: boolean;
	preview?: boolean;
	liveCards?: readonly LiveCard[];
	liveThinking?: boolean;
	quietUsage?: AgentMessage;
	/** Skills applied by routing. They lead the open list and count toward its height. */
	routedSkills?: readonly string[];
}) {
	const t = useT();
	const mode = useContext(LivePreviewContext);
	const preview = folded || mode !== null;
	// The wait line stands outside this list, the live thought inside it. Both take one of the whole rows.
	const whole = mode === "wait" ? PREVIEW_ROWS - 1 : PREVIEW_ROWS;
	const limit = (mode === "thinking" ? whole - 1 : whole) + 1;
	const list = useRef<HTMLDivElement>(null);
	useListMotion(list, { selector: ":scope > [data-flip-key]", enter: true });
	const readTargets = useMessagesStore(state => state.readTargets);
	const grouped = useBatchRows(messages, useShownCuts(messages.length, appendOnly), timeline, readTargets);
	const live = useToolsStore(state => (preview ? state.liveTools : null));
	const approval = useExtensionUiStore(state =>
		preview && awaitedInput(state) === "approval" ? state.pendingRequests.find(isApprovalRequest)?.title : undefined,
	);
	// A reply takes over the progress cue, but without tools the reasoning row is still
	// the whole preview. Keep its disclosure mounted through the first reply token.
	const previewTools =
		(mode !== null && mode !== "progress") ||
		(preview && (liveCards.length > 0 || grouped.some(row => row.kind !== "message")));
	const asked = useMemo(
		() =>
			approval !== undefined && live
				? askedCall(approval, [...grouped.flatMap(rowCallKeys), ...liveCards.map(card => card.id)], live)
				: undefined,
		[approval, grouped, live, liveCards],
	);
	const { rows, between, waiting } = useMemo(
		() =>
			previewTools && live
				? previewRows(grouped, live, asked, limit, liveCards.length, mode === "tools")
				: { rows: grouped, between: false, waiting: undefined },
		[grouped, live, previewTools, asked, liveCards.length, limit, mode],
	);
	const stageCall = useStageCall();
	const last = rows.at(-1);
	// A note or an earlier thought cannot stand in for the only tool row in a preview.
	const firstTool = rows.findIndex(row => row.kind !== "message");
	const leaveLast =
		!preview && firstTool >= 0 && firstTool < rows.length - 1 && last?.kind === "call" && last.key === stageCall;
	const count = leaveLast ? rows.length - 1 : rows.length;
	const staged = !preview && (firstTool >= 0 || liveCards.length > 1) && liveCards.at(-1)?.id === stageCall;
	const streaming = staged ? liveCards.slice(0, -1) : liveCards;
	// Only a thinking-only preview still needs a limit here. Tool previews were selected above.
	const showThinking = liveThinking && (!previewTools || mode === "thinking");
	const start = preview && !previewTools ? Math.max(0, count + Number(showThinking) - limit) : 0;
	const mounted = useMountedCount(count, preview);
	const shown: { key: string; body: ReactNode }[] = [];
	function add(key: string, body: ReactNode) {
		shown.push({ key, body });
	}
	for (let index = start; index < mounted; index++) {
		const row = rows[index];
		if (!row) continue;
		// A grouped last row keeps its line and count; opened, it leaves the stage's call out.
		const hidden = row === last ? stageCall : null;
		add(
			row.key,
			row.kind === "intent" ? (
				<IntentGroup group={row} hidden={hidden} />
			) : (
				<StepItemView hidden={hidden} item={row} />
			),
		);
	}
	if (showThinking) {
		add("live:thinking", <ReasoningRow live liveLabel={t("chat.thinking.live")} />);
	}
	// A call still arriving can be the one waiting too. The oldest card then gives up its place, not the waiting one.
	const waitingCard = waiting === undefined ? streaming.find(card => card.id === asked) : undefined;
	let cards = preview ? streaming.slice(rows.length - limit) : streaming;
	if (waitingCard && !cards.includes(waitingCard)) cards = [waitingCard, ...cards.slice(1)];
	for (const card of cards) {
		add(card.id, <ToolCard args={card.args} runningIndicator="dot" toolCallId={card.id} toolName={card.name} />);
	}
	if (between) add("live:thinking", <WorkProgress />);
	const cut = preview && shown.length > whole;
	const [first, second] = shown;
	if (cut && first && second && first.key === (waiting ?? waitingCard?.id)) shown.splice(0, 2, second, first);
	const routed = preview ? [] : routedSkills;
	const usage = !mode && quietUsage;
	return shown.length || routed.length || usage ? (
		<div className="omp-step-scroll" data-scroll={(!preview && routed.length + count >= SCROLL_ROWS) || undefined}>
			{routed.map(name => (
				<div
					key={name}
					className="omp-routed-skill flex min-w-0 items-center gap-2 text-sc-sm text-(--sc-text-secondary)"
				>
					<BookOpen aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-accent)" />
					<Badge size="xs">{t("chat.work.routedSkill")}</Badge>{" "}
					<span className="min-w-0 wrap-anywhere text-(--sc-text-muted)">{name}</span>
				</div>
			))}
			{shown.length || usage ? (
				<div className="omp-process-group" ref={appendOnly && preview ? list : undefined}>
					{shown.map(({ key, body }, index) => {
						// Half a row is a hint, not a control.
						const peek = cut && index === 0;
						return (
							<div key={key} data-flip-key={key} data-step-peek={peek || undefined} inert={peek}>
								{body}
							</div>
						);
					})}
					{usage && <UsageRow message={usage} />}
				</div>
			) : null}
		</div>
	) : null;
});
