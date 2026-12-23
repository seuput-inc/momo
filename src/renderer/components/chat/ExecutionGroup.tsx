import { BookOpen, Brain, ChevronRight, type LucideIcon } from "lucide-react";
import {
	type ComponentPropsWithRef,
	type ReactNode,
	useCallback,
	useEffect,
	useLayoutEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { checkKind, commandProgram } from "../../../../resources/gui-bridge/command-verdict-core";
import { formatChatDuration } from "../../../shared/chat/duration";
import { toolRunSentence } from "../../../shared/chat/tool-run-sentence";
import type { AgentMessage } from "../../../shared/rpc-types";
import { githubItemLink } from "../../../shared/session-links";
import { useFrameSelector } from "../../hooks/use-frame-selector";
import { agentDesktopCall } from "../../lib/agent-desktop-name";
import { cx, formatTokens, resultText, uiLocale } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { learningActivity } from "../../lib/learning-activity";
import { isExternalWebUrl, openExternal } from "../../lib/open-external";
import type { summarizeMessagesUsage } from "../../lib/turn-meter";
import { asRecord } from "../../lib/wire-value";
import { xdevWriteTarget } from "../../lib/xdev";
import { useSessionStore } from "../../stores/session";
import { useRuntimeTabId, useSessionRuntime } from "../../stores/session-runtime-context";
import { useTabsStore } from "../../stores/tabs";
import type { TodoSnapshot } from "../../stores/todo";
import { callIdOfEntryKey, selectToolEntry, type ToolEntry, useToolsStore } from "../../stores/tools";
import { useUiStore } from "../../stores/ui";
import { Badge, CopyButton } from "../common";
import { sessionCost } from "../layout/session-metrics";
import { openPeer, peerOpen, peerOverlap } from "../layout/work-board/open-peer";
import { getToolActivity } from "../tools/index";
import type { WorkTurn } from "./chat-stream-utils";
import { LiveStepPeek } from "./LiveStepPeek";
import { formatTokenRate, LiveTurnMeter } from "./TurnOutputMeter";
import { revealStep, type StepReveal, StepRevealContext } from "./work/reveal-step";
import { durationUnits, runSentenceWords } from "./work/run-sentence-words";
import { useRunOutcome, useRunStores, useTurnScope } from "./work/use-work-run";
import { type WorkFact, WorkMetrics } from "./work/WorkFacts";
import { type GroupAgent, isInterruptedError, resolveWorkGroup } from "./work/WorkStatus";
import { firstErrorLine, type OperationCall, workVerdict } from "./work/work-checks";
import { operationLabel, stepOperations, turnScope, workSummaryText } from "./work/work-findings";
import { finishedHeadline, parseTaskResults, runSpan, transcriptTodoSnapshot } from "./work/work-run";
import { messageSourceTimestamp } from "./work/work-turn";
import { isSkippedWork, mergeSkills, skillPromptName } from "./work/work-view";

interface ExecutionGroupProps {
	children: ReactNode;
	/** The goal the card's turn worked under, read back from the transcript (`turnGoals` in work-run.ts). */
	turnGoal?: string;
	className?: string;
	expanded: boolean;
	failureCount?: number;
	live?: boolean;
	/** Usage of the finished group's assistant messages. */
	usage?: ReturnType<typeof summarizeMessagesUsage>;
	onExpandedChange: (expanded: boolean) => void;
	stepCount: number;
	toolCallIds: readonly string[];
	/** The group's reasoning is streaming right now (live step preview). */
	thinkingLive?: boolean;
	answering?: boolean;
	hasReasoning?: boolean;
	/** Timestamp of stock's empty aborted reply after this group. */
	stoppedAt?: number;
	todoSnapshots?: readonly TodoSnapshot[];
	notes?: readonly AgentMessage[];
	/** Skills the prompts that began this run named (`/skill:<name>`): used skills like the ones it read. */
	leadingSkills?: readonly string[];
	routedSkills?: readonly string[];
	/** A later work card exists in this session; this one never shows a running head. */
	superseded?: boolean;
	/** A step asked for from outside the transcript (the work board): shown like a finding's, once opened. */
	revealRequest?: StepReveal | null;
	/**
	 * The turn this card is part of (`workTurns`): which of its failures the work ended on is the turn's to say. Without
	 * one, the card is a turn of its own.
	 */
	turn?: WorkTurn;
	/** The card is its turn's last: the turn's own error end, its agents' and its reported failures are this card's. */
	endsTurn?: boolean;
}

/** A completion notice only for agents that have a lane: the lane already states it. */
function settlesLanesOnly(message: AgentMessage, lanes: ReadonlySet<string>): boolean {
	if (message.role !== "custom" || message.customType !== "async-result") return false;
	const jobs = asRecord(message.details)?.jobs;
	const ids = Array.isArray(jobs)
		? jobs.map(job => {
				const record = asRecord(job);
				return record?.type === undefined || record.type === "task"
					? [record?.agentId, record?.jobId].find(id => typeof id === "string" && lanes.has(id))
					: undefined;
			})
		: parseTaskResults(resultText(message.content)).map(result => (lanes.has(result.id) ? result.id : undefined));
	return ids.length > 0 && ids.every(id => id !== undefined);
}

/**
 * One work card for a reasoning/tool run. Its head carries the run's single
 * summary: how it ended, then what the whole run (main agent and subagents)
 * produced — the same ledger the outcome lists — and its span from stock's own
 * timestamps, so a reloaded session reads exactly as it did live. Its open
 * state is owned by ChatStream so streaming updates and live-to-final row
 * replacement cannot override the user's choice.
 */
/** A read of `xd://<tool>` is the tool's own docs, read before its first use: no file was read. */
function isToolDocsRead(entry: Pick<ToolEntry, "toolName" | "args">): boolean {
	return entry.toolName === "read" && typeof entry.args.path === "string" && entry.args.path.startsWith("xd://");
}

/** Goals finished cards worked under, by tab and first call; the newest 512, as the disclosure store keeps its own. */
const turnGoals = new Map<string, string>();

function rememberTurnGoal(key: string, goal: string): void {
	turnGoals.delete(key);
	turnGoals.set(key, goal);
	if (turnGoals.size > 512) turnGoals.delete(turnGoals.keys().next().value ?? "");
}

export function WorkFrame({ className, ...props }: ComponentPropsWithRef<"section">) {
	return <section className={cx("omp-execution-group min-w-0", className)} {...props} />;
}

export function ExecutionGroup({
	children,
	className,
	expanded: requestedExpanded,
	failureCount = 0,
	live = false,
	usage,
	onExpandedChange,
	stepCount,
	toolCallIds,
	thinkingLive = false,
	answering = false,
	hasReasoning,
	stoppedAt,
	todoSnapshots,
	notes,
	leadingSkills,
	routedSkills,
	superseded = false,
	revealRequest = null,
	turn,
	endsTurn = true,
	turnGoal,
}: ExecutionGroupProps) {
	const t = useT();
	const openPreview = useUiStore(state => state.openPreview);
	const sectionRef = useRef<HTMLElement>(null);
	// The step a finding asked to show: the opened body looks for it once it is mounted.
	const [reveal, setReveal] = useState<StepReveal | null>(null);
	// A step asked for from outside (the work board, through ChatStream, which opened this card): show it too.
	useEffect(() => {
		if (revealRequest) setReveal({ key: revealRequest.key });
	}, [revealRequest]);
	const setPanelTab = useUiStore(state => state.setPanelTab);
	const liveGoal = useSessionStore(state => (live ? state.goal?.objective : undefined));
	const cwd = useSessionStore(state => state.cwd);
	const sessionRuns = useSessionStore(state => superseded && state.isStreaming);
	const checkoutPeers = useSessionStore(state => state.checkoutPeers);
	const tabs = useTabsStore(state => state.tabs);
	const runtimeTabId = useRuntimeTabId();
	const readOnly = useSessionRuntime()?.readOnly;
	// The goal the turn worked under, kept by its first call once it finishes: the session's goal is only the latest
	// one, and a finished card must never take a goal set after it.
	const goalKey = toolCallIds[0] === undefined ? undefined : `${runtimeTabId ?? ""}\u0000${toolCallIds[0]}`;
	useEffect(() => {
		if (goalKey && liveGoal) rememberTurnGoal(goalKey, liveGoal);
	}, [goalKey, liveGoal]);
	const activeTabId = useTabsStore(state => state.activeTabId);
	const device = tabs.find(tab => tab.id === (runtimeTabId ?? activeTabId))?.device;
	const { tools, messages } = useRunStores();
	// Primitive selector: encode (running, skipped, interrupted, span, reads, searches, desktop steps)
	// so unrelated tool events — partial results on cards outside this group — never re-render it.
	const encoded = useToolsStore(s => {
		let running = 0;
		let skipped = 0;
		let interrupted = 0;
		let reads = 0;
		let searches = 0;
		let desktop = 0;
		let start = Number.POSITIVE_INFINITY;
		let end = 0;
		for (const id of toolCallIds) {
			const entry = selectToolEntry(s, id);
			if (!entry) continue;
			if (entry.status === "aborted") {
				// Stock's internal interrupt_skipped waits are not steps; a user-interrupted call is.
				if (isSkippedWork(entry)) skipped++;
				else interrupted++;
				continue;
			}
			if (entry.status === "pending" || entry.status === "running") running++;
			else if (isInterruptedError(entry, stoppedAt)) interrupted++;
			const { activity } = getToolActivity(entry.toolName, entry.args);
			if (agentDesktopCall(entry.toolName, entry.args)) desktop++;
			else if (activity === "read" && !isToolDocsRead(entry)) reads++;
			else if (activity === "search") searches++;
			start = Math.min(start, entry.startTime);
			end = Math.max(end, entry.endTime ?? 0);
		}
		const span = Number.isFinite(start) && end > start ? end - start : 0;
		return [running, skipped, interrupted, span, reads, searches, desktop].join(":");
	});
	const [running = 0, skipped = 0, interruptedTools = 0, toolSpanMs = 0, reads = 0, searches = 0, desktopSteps = 0] =
		encoded.split(":").map(Number);
	const { outcome, agents } = useRunOutcome(toolCallIds, stoppedAt);
	// The run's clock as a primitive: a history page prepended or a message committed
	// elsewhere re-renders only the cards whose own clock it moved.
	const clockKey = useFrameSelector(messages, state => {
		const entries = tools.getState();
		const callIds = toolCallIds.flatMap(key => {
			const id = callIdOfEntryKey(key);
			return toolCallIds.includes(entries.entryKeyForCallId(id)) ? [id] : [];
		});
		const { startedAt, spanMs } = runSpan([state.messages, state.liveMessages], callIds);
		// A live run still only thinking has no call yet: its clock starts with the reply streaming
		// now, the same stock message whose first call the clock reads from then on.
		const thinkingFrom =
			startedAt === undefined && live && state.streamingMessage
				? messageSourceTimestamp(state.streamingMessage)
				: undefined;
		return `${startedAt ?? thinkingFrom ?? ""}:${spanMs}`;
	});
	const [clockStart = "", clockSpan = "0"] = clockKey.split(":");
	const clock = { startedAt: clockStart ? Number(clockStart) : undefined, spanMs: Number(clockSpan) };
	const groupEntries = toolCallIds.flatMap(id => {
		const entry = selectToolEntry(tools.getState(), id);
		return entry ? [[id, entry] as const] : [];
	});
	// The session's goal while live; then what the transcript says the turn worked under; then the goal this window
	// saw it run under (one set outside the transcript, from the Goal mode).
	const goal = liveGoal ?? turnGoal ?? (goalKey ? turnGoals.get(goalKey) : undefined);
	const sharedScope = useTurnScope(turn);
	// biome-ignore lint/correctness/useExhaustiveDependencies: `outcome` changes with every status of the entries read here.
	const verdict = useMemo(() => {
		// A card without a turn is one of its own; the turn's error end belongs to its last card only.
		const scope = !sharedScope
			? turnScope(groupEntries, outcome.commands, { running: live, failedEnd: false })
			: sharedScope.failedEnd && !endsTurn
				? { ...sharedScope, failedEnd: false }
				: sharedScope;
		return workVerdict(outcome.commands, cwd, stepOperations(groupEntries, stoppedAt), scope);
	}, [outcome, toolCallIds.join("\u0000"), stoppedAt, cwd, sharedScope, endsTurn, live]);
	const { checks } = verdict;
	const callLabel = (call: OperationCall) =>
		`${call.agentName ? `${call.agentName}: ` : ""}${operationLabel(call, cwd)}`;
	const recovered = [...new Set(verdict.recovered.map(callLabel))];
	const passedOver = [...new Set(verdict.passedOver.map(callLabel))];
	// Every failure the work did not end on, fixed or gone past: one quiet note, never red.
	const intermediate = [...verdict.recovered, ...verdict.passedOver].sort(
		(a, b) => (a.startTime ?? 0) - (b.startTime ?? 0),
	);
	// Its agents' and its reported failures are the work's end only on the card that ends a finished turn.
	const lastOfWork = !(sharedScope?.running ?? live) && (!turn || endsTurn);
	const groupAgents: GroupAgent[] = agents.map(node => {
		const parent = node.parentToolCallId
			? selectToolEntry(tools.getState(), tools.getState().entryKeyForCallId(node.parentToolCallId))
			: undefined;
		return {
			status: node.status,
			parent:
				!parent || parent.status === "pending" || parent.status === "running"
					? "running"
					: isInterruptedError(parent, stoppedAt)
						? "interrupted"
						: parent.status === "error" || parent.isError
							? "failed"
							: "done",
		};
	});
	const { state, failed, interrupted, runningAgents } = resolveWorkGroup({
		live,
		runningTools: running,
		// A completed turn can have a failed check. Its check finding names the failure.
		failedTools: turn?.answer ? 0 : verdict.failedCalls,
		reportedFailures: lastOfWork ? failureCount : 0,
		agentFailures: lastOfWork,
		interruptedTools,
		agents: groupAgents,
		superseded,
		sessionRuns,
		stopped: stoppedAt !== undefined,
		turnFailed: lastOfWork && sharedScope?.failedEnd === true,
	});
	const inlineSteps = state === "running" && toolCallIds.length > skipped;
	// A visible reply or a detached agent's lane already shows that work continues.
	const progressVisible = answering || (runningAgents > 0 && !thinkingLive);
	// Remember the reader's choice for the finished card. Live tools always use the short list.
	const expanded = requestedExpanded && !inlineSteps;
	useEffect(() => (reveal && expanded ? revealStep(sectionRef.current, reveal.key) : undefined), [reveal, expanded]);
	const totalSteps = Math.max(0, stepCount - skipped);
	const plural = totalSteps === 1 ? "" : "s";
	// Every fact of a finished card, for the head button's accessible name and Copy summary. The head itself draws its
	// time and the step count (or, for a card that produced nothing, what it read and searched): the verdict blocks,
	// chips and agent lanes below carry every other fact.
	const facts: string[] = [];
	const say = (fact: string) => {
		facts.push(fact);
	};
	if (failed > 0) say(t("chat.work.commandsFailed", { count: failed }));
	if (state === "interrupted" && interrupted > 0) say(t("chat.work.interruptedCount", { count: interrupted }));
	const intermediateSentence = t("chat.work.intermediateSentence", {
		count: intermediate.length,
		plural: intermediate.length === 1 ? "" : "s",
	});
	if (intermediate.length) say(intermediateSentence);
	const produced = facts.length;
	if (outcome.files.length) {
		const hasStats = outcome.files.some(file => file.added !== undefined);
		const added = outcome.files.reduce((sum, file) => sum + (file.added ?? 0), 0);
		const removed = outcome.files.reduce((sum, file) => sum + (file.removed ?? 0), 0);
		const files = t("chat.work.filesChanged", {
			count: outcome.files.length,
		});
		say(hasStats ? `${files} +${added} −${removed}` : files);
	}
	// What the commands checked reads as its result ("tests passed", "build failed"); the
	// other commands keep their count.
	const checkLabels = checks.map(check => {
		const verdict = check.passed ? "passed" : "failed";
		const count = check.passed ? check.tests?.passed : check.tests?.failed;
		return {
			passed: check.passed,
			label:
				count !== undefined
					? t(`chat.work.check.${check.kind}.${verdict}Count`, { count })
					: t(`chat.work.check.${check.kind}.${verdict}`),
		};
	});
	for (const check of checkLabels) say(check.label);
	const otherCommands = outcome.commands.filter(
		command => (command.status !== "passed" && command.status !== "failed") || !checkKind(command.command),
	).length;
	if (otherCommands) say(t("chat.work.commandsRun", { count: otherCommands }));
	if (agents.length) say(t("chat.work.agentsDone", { count: agents.length }));
	// agent-desktop's calls, looks and actions alike, are counted as desktop steps: Orca's sentence has no word for them.
	const desktopFact = desktopSteps ? t("chat.work.desktopSteps", { count: desktopSteps }) : undefined;
	// Skills in the order the run met them: the prompt that began it, skills injected into it, then the ones it read.
	const skills = mergeSkills(
		(leadingSkills ?? []).map(name => ({ name })),
		(notes ?? []).flatMap(note => {
			const name = skillPromptName(note);
			return name ? [{ name }] : [];
		}),
		outcome.skills,
	);
	// A route and a later read or patch of the same skill name count once.
	// Keep management calls out of the "Skills used" finding.
	const skillNames = new Set([...(routedSkills ?? []), ...skills.map(skill => skill.name)]);
	let unnamedSkills = 0;
	let memoryCalls = 0;
	let toolCount = 0;
	for (const [, entry] of groupEntries) {
		if (isSkippedWork(entry)) continue;
		toolCount++;
		const activity = learningActivity(entry.toolName, entry.args);
		if (activity?.kind === "memory") memoryCalls++;
		else if (activity?.kind === "skill") {
			if (activity.target) skillNames.add(activity.target);
			else unnamedSkills++;
		}
	}
	const skillCount = skillNames.size + unnamedSkills;
	const shownParts: { label: string; icon?: LucideIcon; count?: number }[] = [];
	const hasLearning = skillCount > 0 || memoryCalls > 0;
	const showToolCount = hasLearning || (state === "running" && toolCount > 1);
	if (showToolCount && toolCount) {
		shownParts.push({ label: t("chat.work.toolsOnly", { tools: toolCount, plural: toolCount === 1 ? "" : "s" }) });
	}
	if (skillCount) {
		const label = t("chat.work.skillCount", { count: skillCount, plural: skillCount === 1 ? "" : "s" });
		shownParts.push({ label, icon: BookOpen, count: skillCount });
		say(label);
	}
	if (memoryCalls) {
		const label = t("chat.work.memoryCount", { count: memoryCalls, plural: memoryCalls === 1 ? "" : "s" });
		shownParts.push({ label, icon: Brain, count: memoryCalls });
		say(label);
	}
	// A card that produced nothing names what it read and searched among its facts (the button's name, Copy summary);
	// its head says the same in Orca's sentence.
	if (facts.length === produced) {
		if (desktopFact) say(desktopFact);
		if (reads) say(t("chat.process.kind.read", { count: reads }));
		if (searches) say(t("chat.process.kind.search", { count: searches, plural: searches === 1 ? "" : "es" }));
		if (facts.length === produced) say(t("chat.work.stepCount", { total: totalSteps, plural }));
	}
	const summary =
		state === "running" && running > 0
			? t("chat.process.statusRunning", { running, total: totalSteps, plural })
			: state === "running" && runningAgents > 0
				? t("chat.process.statusAgents", { count: runningAgents })
				: state === "running"
					? t("chat.process.statusWorking", { total: totalSteps, plural })
					: facts.join(" · ");
	const spanMs = clock.spanMs || toolSpanMs;
	// Orca's turn status (`NativeChatWorkingStatus`): a settled run reads "Worked for 1m 3s", "Interrupted after …" or
	// "Failed after …", in Orca's duration words.
	const duration = state !== "running" && spanMs > 0 ? formatChatDuration(spanMs / 1000, durationUnits(t)) : null;
	const turnStatus = duration
		? t(
				state === "failed"
					? "chat.work.failedAfter"
					: state === "interrupted"
						? "chat.work.interruptedAfter"
						: "chat.work.workedFor",
				{ duration },
			)
		: undefined;
	// Orca's run header (`NativeChatToolRun`): what the calls did, in first-use order, instead of a step count. A device
	// call is named by its device (`write xd://lsp` is a lookup, not an edit); agent-desktop's calls are the desktop
	// steps before it, and a read of `xd://<tool>` docs is no file read.
	if (!showToolCount) {
		const runSentence = toolRunSentence(
			groupEntries.flatMap(([, entry]) =>
				isSkippedWork(entry) || agentDesktopCall(entry.toolName, entry.args) || isToolDocsRead(entry)
					? []
					: [
							{
								name: (entry.toolName === "write" && xdevWriteTarget(entry.args)) || entry.toolName,
								command: entry.args.command ?? entry.args.cmd,
							},
						],
			),
			{ live: state === "running" },
			runSentenceWords(t),
		);
		if (state !== "running" && desktopFact) shownParts.push({ label: desktopFact });
		if (runSentence) shownParts.push({ label: runSentence });
		if (!shownParts.length) shownParts.push({ label: t("chat.work.stepCount", { total: totalSteps, plural }) });
	}
	if (hasReasoning && toolCount) shownParts.unshift({ label: t("chat.work.thinking") });
	const commandFailures = verdict.failedCommands.filter(command => !checkKind(command.command));
	// A failure whose call said nothing is named by that call, so the chip never reads a bare "Error".
	const failedCall = verdict.error?.cause
		? undefined
		: [...verdict.failedSteps, ...verdict.failedCommands].find(
				call => call.toolCallId !== undefined && call.toolCallId === verdict.error?.toolCallId,
			);
	const error =
		state === "running" || !verdict.error
			? undefined
			: failedCall
				? { ...verdict.error, cause: callLabel(failedCall) }
				: verdict.error;
	const previewUrl =
		state === "running" ? undefined : outcome.commands.findLast(command => command.previewUrl)?.previewUrl;
	const changed = state !== "running" && outcome.files.length > 0;
	// The run's todo as its own todo call recorded it, so a reload shows the same row as live.
	const todo = transcriptTodoSnapshot(groupEntries) ?? todoSnapshots?.at(-1);
	// Finishing the run is not the same as passing its checks or finishing its todo list.
	const mark =
		state !== "complete"
			? undefined
			: error
				? "failed"
				: todo?.phases.some(phase =>
							phase.tasks.some(task => task.status !== "completed" && task.status !== "abandoned"),
						)
					? "pending"
					: undefined;
	const headline =
		mark === "failed"
			? t(checks.some(check => !check.passed) ? "chat.work.verdict.failed" : "chat.work.verdict.stepFailed")
			: mark === "pending"
				? t("chat.work.todosRemain")
				: state === "failed" || state === "interrupted"
					? (turnStatus ?? t(`chat.work.${state}`))
					: (finishedHeadline({ goal, todo }) ?? turnStatus);
	// The head shows the time once: in the headline when it is the turn status, else at the toggle's start.
	const toggleDuration = headline === turnStatus ? null : duration;
	const lanes = new Set(agents.map(agent => agent.id));
	const shownNotes = notes?.filter(note => !settlesLanesOnly(note, lanes));
	const counts = shownParts.map(part => part.label).join(" · ");
	// Only hand off focus if the element disappearing from this card owned it.
	const restoreFocus = useRef(false);
	const trackFocus = useCallback((element: HTMLElement | null) => {
		if (!element) return;
		return () => {
			if (element.contains(element.ownerDocument.activeElement)) restoreFocus.current = true;
		};
	}, []);
	useLayoutEffect(() => {
		if (!restoreFocus.current) return;
		restoreFocus.current = false;
		const section = sectionRef.current;
		if (!section || section.ownerDocument.activeElement !== section.ownerDocument.body) return;
		section
			.querySelector<HTMLElement>(
				inlineSteps ? ".omp-execution-group-body .omp-tool-header" : ".omp-execution-group-header",
			)
			?.focus({ preventScroll: true });
	}, [inlineSteps]);
	const toggle = () => {
		if (expanded) setReveal(null);
		onExpandedChange(!expanded);
	};
	const label = `${[toggleDuration, counts].filter(Boolean).join(" · ")}. ${t("chat.process.title")}: ${summary}${duration && !toggleDuration ? ` · ${duration}` : ""}`;
	const header = inlineSteps ? null : (
		// controls-ok: the omp-execution-group-header class draws the whole control
		<button
			ref={trackFocus}
			aria-expanded={expanded}
			data-row-hit
			className={cx(
				"omp-execution-group-header omp-execution-group-header--embedded flex min-h-7 w-fit max-w-full min-w-0 items-center gap-1.5 rounded-(--sc-radius-sm) px-1.5 text-left text-sc-sm transition-colors duration-(--sc-duration-instant)",
				state === "failed"
					? "text-(--sc-danger)"
					: "text-(--sc-text-muted) hover:text-(--sc-text) aria-expanded:text-(--sc-text-secondary)",
			)}
			onClick={toggle}
			type="button"
			// The words the toggle shows come first, so a voice command can name it by them; every fact follows.
			aria-label={label}
		>
			{/* Keep the time and activity on one line. A narrow header drops whole facts
			    from the end, while its accessible name still reads every one. */}
			<span className={cx("omp-summary-line", state !== "running" && hasLearning && "@container/activity flex-1")}>
				<span className="omp-summary-facts">
					{toggleDuration ? (
						<span className="omp-summary-part omp-execution-group-duration tabular-nums text-(--sc-text-subtle)">
							{toggleDuration}
						</span>
					) : null}
					{shownParts.length ? (
						<span className="omp-execution-group-summary" role={state === "running" ? undefined : "status"}>
							{shownParts.map(({ label, icon: Icon, count }, index) => (
								<span className="omp-summary-part" key={label}>
									{index ? " · " : null}
									{Icon ? (
										<span
											className="@max-[16rem]/activity:after:content-[attr(data-count)]"
											data-count={count}
										>
											<Icon aria-hidden className="inline size-(--sc-icon-sm) align-text-bottom me-1" />
											<span className="@max-[16rem]/activity:sr-only">{label}</span>
										</span>
									) : (
										label
									)}
								</span>
							))}
						</span>
					) : null}
				</span>
				{state === "running" ? <LiveTurnMeter /> : null}
			</span>
			<ChevronRight
				aria-hidden="true"
				className={cx(
					"omp-disclosure-chevron size-(--sc-icon-sm) shrink-0 text-(--sc-text-subtle)",
					expanded && "rotate-90",
				)}
			/>
		</button>
	);
	const show = (key?: string) => {
		onExpandedChange(true);
		if (key) setReveal({ key });
	};
	const usageText =
		usage &&
		[
			usage.tokens > 0 && t("chat.meter.tokens", { tokens: formatTokens(usage.tokens) }),
			usage.costKnown && sessionCost(usage),
		]
			.filter(Boolean)
			.join(" · ");
	const usageTitle =
		usage &&
		[
			usage.tokens > 0 && t("chat.meter.tokens", { tokens: usage.tokens.toLocaleString(uiLocale()) }),
			usage.rate > 0 && t("chat.meter.average", { rate: formatTokenRate(usage.rate) }),
		]
			.filter(Boolean)
			.join(" · ");
	const copyButton = (
		<CopyButton
			className="omp-work-copy"
			label={t("chat.work.copySummary")}
			text={() =>
				workSummaryText({
					head: [headline, [toggleDuration, ...facts].filter(Boolean).join(" · "), usageText]
						.filter(Boolean)
						.join("\n"),
					cause: error?.cause,
					files: outcome.files,
					checks: checkLabels,
					recovered,
					passedOver,
					previewUrl,
					labels: {
						cause: t("chat.work.copy.cause"),
						changed: t("chat.work.copy.changed", { count: outcome.files.length }),
						checks: t("chat.work.copy.checks"),
						recovered: t("chat.work.copy.recovered"),
						passedOver: t("chat.work.copy.passedOver"),
						preview: t("chat.work.chip.preview"),
						deleted: t("chat.work.copy.deleted"),
					},
				})
			}
		/>
	);
	// What the run did, finished cards only so a running card never reflows: what failed (each a verdict block with
	// its cause and exit code), then what changed, what passed and the dev server, each one button.
	const metrics: WorkFact[] = [];
	if (state !== "running") {
		const exitMeta = (code: number | null | undefined) =>
			code !== null && code !== undefined && code !== 0 ? t("chat.work.exit", { code }) : undefined;
		const checkFact = (check: (typeof checks)[number], index: number): WorkFact => {
			const sentence = checkLabels[index]?.label ?? "";
			const count = check.passed ? check.tests?.passed : check.tests?.failed;
			const exit = check.passed ? undefined : exitMeta(check.exitCode);
			return {
				key: `check-${check.kind}-${index}`,
				finding: check.passed ? (check.kind === "test" ? "tests" : `check-${check.kind}`) : "error",
				tone: check.passed ? "ok" : "fail",
				icon: check.passed ? "check" : "error",
				// A failed check reads as its verdict ("2 tests failed"); a passing one stays short ("Tests 128").
				label: check.passed
					? t(check.kind === "test" ? "chat.work.chip.tests" : `chat.work.metric.${check.kind}`)
					: sentence,
				...(count !== undefined && check.passed ? { figure: count } : {}),
				...(!check.passed && check.cause ? { detail: check.cause } : {}),
				...(exit ? { meta: exit } : {}),
				sentence,
				title: !check.passed
					? t("chat.work.cause.open")
					: check.kind === "test"
						? t("chat.work.chip.testsOpen")
						: sentence,
				onSelect: () => show(check.toolCallId),
			};
		};
		const checkFacts = checks.map((check, index) => checkFact(check, index));
		// A failed command that is no check reads as a verdict too; the last one is the one shown (the run's latest word).
		// It is named only when one program set its exit code; a chain whose failing step its exit cannot tell says so.
		const commandFacts = commandFailures.map((command, index): WorkFact => {
			const program = commandProgram(command.command);
			const label = program
				? t("chat.work.metric.commandFailed", {
						command: program.length > 24 ? `${program.slice(0, 23)}…` : program,
					})
				: t("tools.bash.failed");
			const cause = firstErrorLine(command.text ?? "");
			const exit = exitMeta(command.exitCode);
			return {
				key: `command-${index}`,
				finding: "error",
				tone: "fail",
				icon: "error",
				label,
				...(cause ? { detail: cause } : {}),
				...(exit ? { meta: exit } : {}),
				sentence: `${label}: ${command.command}`,
				title: t("chat.work.cause.open"),
				// A subagent's command has no call of ours to reveal: the click just opens the steps.
				onSelect: () => show(command.toolCallId),
			};
		});
		// One verdict block, never a stack: the failing check first, else the last failed command; the rest fold into
		// one quiet line of it that opens the steps.
		const failures = [...checkFacts.filter((_, index) => !checks[index]?.passed), ...commandFacts.toReversed()];
		const [primary] = failures;
		if (primary) {
			const others = failures.length - 1;
			metrics.push(
				others > 0
					? {
							...primary,
							more: { label: t("chat.work.verdict.more", { count: others }), onSelect: () => show() },
						}
					: primary,
			);
		} else if (error) {
			metrics.push({
				key: "error",
				finding: "error",
				tone: "fail",
				icon: "error",
				label: t("chat.work.chip.error"),
				...(error.cause ? { detail: error.cause } : {}),
				sentence: `${t("chat.work.chip.error")}${error.cause ? `: ${error.cause}` : ""}`,
				title: t("chat.work.cause.open"),
				onSelect: () => show(error.toolCallId),
			});
		}
		const [firstNote] = intermediate;
		if (firstNote) {
			const fixed = new Set(verdict.recovered);
			metrics.push({
				key: "intermediate",
				finding: "intermediate",
				tone: "neutral",
				icon: "note",
				label: t("chat.work.chip.intermediate"),
				figure: intermediate.length,
				sentence: intermediateSentence,
				// One line per failure: fixed by a later run, or gone past with what it printed.
				title: intermediate
					.map(call => {
						if (fixed.has(call)) return `✕ → ✓ ${callLabel(call)}`;
						const cause = call.text ? firstErrorLine(call.text) : undefined;
						return `✕ ${callLabel(call)}${cause ? `: ${cause}` : ""}`;
					})
					.join("\n"),
				onSelect: () =>
					show(
						"toolCallId" in firstNote && typeof firstNote.toolCallId === "string"
							? firstNote.toolCallId
							: undefined,
					),
			});
		}
		const stopped = outcome.commands.filter(command => command.status === "interrupted");
		if (stopped.length) {
			metrics.push({
				key: "stopped",
				finding: "stopped",
				tone: "neutral",
				icon: "stopped",
				label: t("chat.work.interruptedCount", { count: stopped.length }),
				sentence: t("chat.work.interruptedCount", { count: stopped.length }),
				title: t("chat.work.metric.stopped"),
				onSelect: () => show(stopped[0]?.toolCallId),
			});
		}
		const unknown = outcome.commands.filter(command => command.status === "unknown");
		if (unknown.length) {
			metrics.push({
				key: "unknown",
				finding: "unknown",
				tone: "neutral",
				icon: "stopped",
				label: t("chat.work.unknown"),
				sentence: t("chat.work.unknown"),
				title: t("chat.work.unknown"),
				onSelect: () => show(unknown[0]?.toolCallId),
			});
		}
		if (changed) {
			const stats = outcome.files.some(file => file.added !== undefined);
			const added = outcome.files.reduce((sum, file) => sum + (file.added ?? 0), 0);
			const removed = outcome.files.reduce((sum, file) => sum + (file.removed ?? 0), 0);
			metrics.push({
				key: "files",
				finding: "changes",
				tone: "neutral",
				icon: "files",
				label: t("chat.work.metric.files"),
				figure: (
					<>
						{outcome.files.length}
						{stats ? (
							<span className="omp-work-diff">
								<span data-diff="added">+{added}</span> <span data-diff="removed">−{removed}</span>
							</span>
						) : null}
					</>
				),
				sentence: t("chat.work.filesChanged", { count: outcome.files.length }),
				// The Changes panel belongs to the active tab. A journal can show its recorded edits here.
				title: t(readOnly ? "chat.work.steps" : "chat.work.openChanges"),
				onSelect: () => (readOnly ? show() : setPanelTab("diff")),
			});
		}
		const shared = changed
			? peerOverlap(
					outcome.files.map(file => file.path),
					checkoutPeers,
					cwd,
				)
			: [];
		const firstShared = shared[0];
		if (firstShared) {
			const count = new Set(shared.flatMap(overlap => overlap.files)).size;
			const target = peerOpen(firstShared.peer, { tabs, device });
			metrics.push({
				key: "overlap",
				finding: "overlap",
				tone: "neutral",
				icon: "peers",
				label: t("chat.work.chip.overlap"),
				figure: count,
				sentence: t("chat.work.chip.overlapSentence", { count, plural: count === 1 ? "" : "s" }),
				title: shared
					.map(
						({ peer, scope, files }) =>
							`${peer.title}${peer.task ? ` · ${peer.task}` : ""}${scope === "repo" ? ` (${t("workBoard.session.peers.otherWorktree")})` : ""}: ${files.map(file => file.slice(file.lastIndexOf("/") + 1)).join(", ")}`,
					)
					.join("\n"),
				onSelect: () => {
					if (target) void openPeer(target);
				},
			});
		}
		if (outcome.protections.length) {
			const count = outcome.protections.length;
			metrics.push({
				key: "protected",
				finding: "protected",
				tone: "neutral",
				icon: "protected",
				label: t("chat.work.chip.protected"),
				figure: count,
				sentence: t("chat.work.chip.protectedSentence", { count, plural: count === 1 ? "" : "s" }),
				title: outcome.protections
					.map(({ what, agentName }) => (agentName ? `${what} (${agentName})` : what))
					.join("\n"),
				onSelect: () => show(outcome.protections.find(protection => protection.toolCallId)?.toolCallId),
			});
		}
		metrics.push(...checkFacts.filter((_, index) => checks[index]?.passed));
		if (!readOnly && previewUrl) {
			metrics.push({
				key: "preview",
				finding: "preview",
				tone: "neutral",
				icon: "preview",
				label: t("chat.work.chip.preview"),
				sentence: t("chat.work.chip.previewOpen", { url: previewUrl }),
				title: t("chat.work.chip.previewOpen", { url: previewUrl }),
				onSelect: () => openPreview(previewUrl),
			});
		}
		// The pull requests its `gh pr create` opened (Orca's opened-PR row under the reply), each opening in the PR
		// Center when it is this checkout's repository's (loaded on use: the PR Center's store stays off the first screen).
		for (const url of new Set(outcome.commands.flatMap(command => command.pullRequestUrl ?? []))) {
			if (readOnly && !isExternalWebUrl(url)) continue;
			const link = githubItemLink(url);
			metrics.push({
				key: `pr:${url}`,
				finding: "pull-request",
				tone: "neutral",
				icon: "pr",
				label: link ? `#${link.number}` : t("chat.work.chip.pullRequest"),
				sentence: t("chat.work.chip.pullRequestOpen", { url }),
				title: url,
				onSelect: () => {
					if (readOnly || !link) return openExternal(url);
					import("../../lib/open-pull-request").then(
						module => module.openPullRequest({ device, cwd }, link, url),
						() => openExternal(url),
					);
				},
			});
		}
		// A single read already names the skill on its timeline row. Keep the shortcut for
		// multiple reads, a prompt or a subagent, whose names may be outside the timeline.
		const singleRead = expanded && skills.length === 1 && skills[0]?.toolCallId && !skills[0].agentName;
		if (skills.length && !singleRead) {
			const [first, ...rest] = skills;
			const names = skills.map(skill => skill.name).join(", ");
			const shownAt = skills.find(skill => skill.toolCallId);
			metrics.push({
				key: "skills",
				finding: "skills",
				tone: "neutral",
				icon: "skill",
				label: first?.name ?? "",
				...(rest.length ? { figure: `+${rest.length}` } : {}),
				sentence: t("chat.work.chip.skills", { names }),
				title: skills
					.map(skill => (skill.agentName ? `${skill.name} (${skill.agentName})` : skill.name))
					.join("\n"),
				onSelect: () => show(shownAt?.toolCallId),
			});
		}
	}
	const findings =
		metrics.length || usageText ? (
			<WorkMetrics
				facts={metrics}
				folded={!expanded}
				usage={
					usageText && (
						<span className="omp-work-usage" title={usageTitle}>
							{usageText}
						</span>
					)
				}
			/>
		) : null;
	const canCopy = state !== "running";

	return (
		<WorkFrame
			className={className}
			data-state={state}
			data-live-steps={inlineSteps || undefined}
			data-verdict={mark === "failed" ? mark : undefined}
			ref={sectionRef}
		>
			<LiveStepPeek
				inlineSteps={inlineSteps ? (progressVisible ? "progress" : "tools") : null}
				compact={!expanded && (state === "running" || (state === "complete" && !mark))}
				mark={mark}
				compactCounts={toolCount ? counts : undefined}
				summaryRow={
					canCopy ? (
						<>
							{copyButton}
							{header}
						</>
					) : (
						header
					)
				}
				findings={findings}
				thinkingLive={thinkingLive}
				toolCallIds={toolCallIds}
				state={state}
				stoppedAt={stoppedAt}
				liveTail={live}
				todoSnapshots={todo ? [todo] : undefined}
				notes={shownNotes}
				headline={headline}
				runStartedAt={clock.startedAt}
			>
				{(live || inlineSteps || expanded) && (
					<StepRevealContext.Provider value={reveal}>
						<div className="omp-execution-group-body" ref={inlineSteps ? trackFocus : undefined}>
							{expanded && routedSkills?.length
								? routedSkills.map(name => (
										<div
											key={name}
											className="omp-routed-skill flex min-w-0 items-center gap-2 text-sc-sm text-(--sc-text-secondary)"
										>
											<BookOpen aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-accent)" />
											<Badge size="xs">{t("chat.work.routedSkill")}</Badge>{" "}
											<span className="min-w-0 wrap-anywhere text-(--sc-text-muted)">{name}</span>
										</div>
									))
								: null}
							{children}
						</div>
					</StepRevealContext.Provider>
				)}
			</LiveStepPeek>
		</WorkFrame>
	);
}
